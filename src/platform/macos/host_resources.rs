//! Host memory, CPU, GPU, temperature, network, battery and disk readings for the
//! client's system widgets. Nothing here needs elevated privileges.

use std::ffi::{c_char, c_void, CStr};
use std::ptr::NonNull;
use std::sync::OnceLock;

use super::super::{BatteryReading, CpuTicks, HostResourceUsage, NetworkBytes, ResourceGauge};

/// The data volume holds user files; `/` is the sealed system snapshot.
const DATA_VOLUME: &CStr = c"/System/Volumes/Data";
const ROOT_VOLUME: &CStr = c"/";

type CfTypeRef = *const c_void;
type CfIndex = isize;
type IoObject = u32;

const CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const CF_NUMBER_SINT32: CfIndex = 3;
const CF_NUMBER_SINT64: CfIndex = 4;
const CF_NUMBER_FLOAT64: CfIndex = 6;
/// Apple's vendor usage page and usage for temperature sensors.
const HID_VENDOR_USAGE_PAGE: i32 = 0xff00;
const HID_TEMPERATURE_USAGE: i32 = 5;
const HID_EVENT_TYPE_TEMPERATURE: i64 = 15;
const HID_TEMPERATURE_LEVEL_FIELD: i32 = HID_EVENT_TYPE_TEMPERATURE as i32 * 65536;
const IO_MAIN_PORT_DEFAULT: u32 = 0;

#[repr(C)]
struct CfDictionaryCallbacks {
    _private: [u8; 0],
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFTypeDictionaryKeyCallBacks: CfDictionaryCallbacks;
    static kCFTypeDictionaryValueCallBacks: CfDictionaryCallbacks;
    fn CFRelease(value: CfTypeRef);
    fn CFGetTypeID(value: CfTypeRef) -> usize;
    fn CFNumberGetTypeID() -> usize;
    fn CFBooleanGetTypeID() -> usize;
    fn CFDictionaryGetTypeID() -> usize;
    fn CFStringGetTypeID() -> usize;
    fn CFBooleanGetValue(value: CfTypeRef) -> u8;
    fn CFNumberCreate(allocator: CfTypeRef, kind: CfIndex, value: *const c_void) -> CfTypeRef;
    fn CFNumberGetValue(number: CfTypeRef, kind: CfIndex, value: *mut c_void) -> u8;
    fn CFStringCreateWithBytes(
        allocator: CfTypeRef,
        bytes: *const u8,
        length: CfIndex,
        encoding: u32,
        external: u8,
    ) -> CfTypeRef;
    fn CFStringGetCString(
        string: CfTypeRef,
        buffer: *mut c_char,
        size: CfIndex,
        encoding: u32,
    ) -> u8;
    fn CFDictionaryCreate(
        allocator: CfTypeRef,
        keys: *const CfTypeRef,
        values: *const CfTypeRef,
        count: CfIndex,
        key_callbacks: *const CfDictionaryCallbacks,
        value_callbacks: *const CfDictionaryCallbacks,
    ) -> CfTypeRef;
    fn CFDictionaryGetValue(dictionary: CfTypeRef, key: CfTypeRef) -> CfTypeRef;
    fn CFArrayGetCount(array: CfTypeRef) -> CfIndex;
    fn CFArrayGetValueAtIndex(array: CfTypeRef, index: CfIndex) -> CfTypeRef;
}

#[link(name = "IOKit", kind = "framework")]
unsafe extern "C" {
    fn IOHIDEventSystemClientCreate(allocator: CfTypeRef) -> CfTypeRef;
    fn IOHIDEventSystemClientSetMatching(client: CfTypeRef, matching: CfTypeRef) -> i32;
    fn IOHIDEventSystemClientCopyServices(client: CfTypeRef) -> CfTypeRef;
    fn IOHIDServiceClientCopyProperty(service: CfTypeRef, key: CfTypeRef) -> CfTypeRef;
    fn IOHIDServiceClientCopyEvent(
        service: CfTypeRef,
        event_type: i64,
        options: i32,
        timestamp: i64,
    ) -> CfTypeRef;
    fn IOHIDEventGetFloatValue(event: CfTypeRef, field: i32) -> f64;
    fn IOServiceMatching(name: *const c_char) -> CfTypeRef;
    fn IOServiceGetMatchingService(main_port: u32, matching: CfTypeRef) -> IoObject;
    fn IOServiceGetMatchingServices(
        main_port: u32,
        matching: CfTypeRef,
        iterator: *mut IoObject,
    ) -> i32;
    fn IOIteratorNext(iterator: IoObject) -> IoObject;
    fn IOObjectRelease(object: IoObject) -> i32;
    fn IORegistryEntryCreateCFProperty(
        entry: IoObject,
        key: CfTypeRef,
        allocator: CfTypeRef,
        options: u32,
    ) -> CfTypeRef;
}

/// An owned CoreFoundation reference, released on drop.
struct Cf(NonNull<c_void>);

impl Cf {
    /// Takes ownership of a reference from a `Create` or `Copy` function.
    fn owned(raw: CfTypeRef) -> Option<Self> {
        NonNull::new(raw.cast_mut()).map(Self)
    }

    fn as_ptr(&self) -> CfTypeRef {
        self.0.as_ptr()
    }

    fn string(text: &str) -> Option<Self> {
        // SAFETY: the bytes are valid UTF-8 of the given length.
        Self::owned(unsafe {
            CFStringCreateWithBytes(
                std::ptr::null(),
                text.as_ptr(),
                text.len() as CfIndex,
                CF_STRING_ENCODING_UTF8,
                0,
            )
        })
    }

    fn int32(value: i32) -> Option<Self> {
        // SAFETY: the pointer refers to an i32 matching the number kind.
        Self::owned(unsafe {
            CFNumberCreate(
                std::ptr::null(),
                CF_NUMBER_SINT32,
                (&value as *const i32).cast(),
            )
        })
    }
}

impl Drop for Cf {
    fn drop(&mut self) {
        // SAFETY: this wrapper owns one reference.
        unsafe { CFRelease(self.as_ptr()) }
    }
}

/// An owned IOKit object, released on drop.
struct IoHandle(IoObject);

impl Drop for IoHandle {
    fn drop(&mut self) {
        // SAFETY: this wrapper owns one reference to a nonzero object.
        unsafe {
            IOObjectRelease(self.0);
        }
    }
}

/// Reads a borrowed CFNumber or CFBoolean as an integer.
fn cf_integer(value: CfTypeRef) -> Option<i64> {
    if value.is_null() {
        return None;
    }
    // SAFETY: `value` is a live CF object; the type checks guard the accessors.
    unsafe {
        let kind = CFGetTypeID(value);
        if kind == CFBooleanGetTypeID() {
            return Some(i64::from(CFBooleanGetValue(value)));
        }
        if kind != CFNumberGetTypeID() {
            return None;
        }
        let mut integer = 0_i64;
        if CFNumberGetValue(value, CF_NUMBER_SINT64, (&mut integer as *mut i64).cast()) != 0 {
            return Some(integer);
        }
        let mut float = 0_f64;
        (CFNumberGetValue(value, CF_NUMBER_FLOAT64, (&mut float as *mut f64).cast()) != 0)
            .then_some(float as i64)
    }
}

fn cf_text(value: CfTypeRef) -> Option<String> {
    // SAFETY: `value` is a live CF object; the type check guards the accessor.
    unsafe {
        if value.is_null() || CFGetTypeID(value) != CFStringGetTypeID() {
            return None;
        }
        let mut buffer = [0 as c_char; 128];
        (CFStringGetCString(
            value,
            buffer.as_mut_ptr(),
            buffer.len() as CfIndex,
            CF_STRING_ENCODING_UTF8,
        ) != 0)
            .then(|| {
                CStr::from_ptr(buffer.as_ptr())
                    .to_string_lossy()
                    .into_owned()
            })
    }
}

fn registry_property(entry: IoObject, key: &str) -> Option<Cf> {
    let key = Cf::string(key)?;
    // SAFETY: `entry` is a live registry entry and `key` a CFString.
    Cf::owned(unsafe { IORegistryEntryCreateCFProperty(entry, key.as_ptr(), std::ptr::null(), 0) })
}

/// Keeps the HID sensor list between samples; enumerating it is the expensive part.
pub(crate) struct HostResourceSampler {
    temperature: Option<TemperatureSensors>,
    top_process: super::top_process::TopProcessTracker,
}

impl HostResourceSampler {
    pub(crate) fn new() -> Self {
        Self {
            temperature: TemperatureSensors::open(),
            top_process: Default::default(),
        }
    }

    pub(crate) fn sample(&mut self) -> Option<HostResourceUsage> {
        let memory = memory_gauge()?;
        Some(HostResourceUsage {
            memory,
            swap: swap_gauge().unwrap_or_default(),
            disk: disk_gauge(DATA_VOLUME)
                .or_else(|| disk_gauge(ROOT_VOLUME))
                .unwrap_or_default(),
            cpu_ticks: cpu_ticks(),
            cpu_temperature: self
                .temperature
                .as_ref()
                .and_then(TemperatureSensors::average_die_temperature),
            gpu_utilization: gpu_utilization(),
            network: network_bytes(),
            battery: battery(),
            top_process: self.top_process.sample(),
        })
    }
}

/// Apple Silicon exposes per-die CPU temperatures as `PMU tdie*` HID sensors.
struct TemperatureSensors {
    _client: Cf,
    services: Cf,
    die_indices: Vec<CfIndex>,
}

impl TemperatureSensors {
    fn open() -> Option<Self> {
        // SAFETY: plain constructor; the result is owned below.
        let client = Cf::owned(unsafe { IOHIDEventSystemClientCreate(std::ptr::null()) })?;
        let keys = [Cf::string("PrimaryUsagePage")?, Cf::string("PrimaryUsage")?];
        let values = [
            Cf::int32(HID_VENDOR_USAGE_PAGE)?,
            Cf::int32(HID_TEMPERATURE_USAGE)?,
        ];
        let key_ptrs = keys.iter().map(Cf::as_ptr).collect::<Vec<_>>();
        let value_ptrs = values.iter().map(Cf::as_ptr).collect::<Vec<_>>();
        // SAFETY: both arrays hold `len` live CF objects; the dictionary retains them.
        let matching = Cf::owned(unsafe {
            CFDictionaryCreate(
                std::ptr::null(),
                key_ptrs.as_ptr(),
                value_ptrs.as_ptr(),
                key_ptrs.len() as CfIndex,
                &kCFTypeDictionaryKeyCallBacks,
                &kCFTypeDictionaryValueCallBacks,
            )
        })?;
        // SAFETY: `client` and `matching` are live; the client copies the matching rules.
        unsafe { IOHIDEventSystemClientSetMatching(client.as_ptr(), matching.as_ptr()) };
        // SAFETY: `client` is live; the copied array is owned below.
        let services = Cf::owned(unsafe { IOHIDEventSystemClientCopyServices(client.as_ptr()) })?;
        let product = Cf::string("Product")?;
        // SAFETY: `services` is a CFArray kept alive by this struct.
        let count = unsafe { CFArrayGetCount(services.as_ptr()) };
        let die_indices = (0..count)
            .filter(|index| {
                // SAFETY: `index` is in bounds; the service is borrowed from the array.
                let service = unsafe { CFArrayGetValueAtIndex(services.as_ptr(), *index) };
                // SAFETY: `service` is a live HID service client.
                let name =
                    Cf::owned(unsafe { IOHIDServiceClientCopyProperty(service, product.as_ptr()) });
                name.and_then(|name| cf_text(name.as_ptr()))
                    .is_some_and(|name| name.contains("tdie"))
            })
            .collect::<Vec<_>>();
        (!die_indices.is_empty()).then_some(Self {
            _client: client,
            services,
            die_indices,
        })
    }

    fn average_die_temperature(&self) -> Option<i16> {
        let readings = self
            .die_indices
            .iter()
            .filter_map(|index| {
                // SAFETY: indices were validated against this retained array.
                let service = unsafe { CFArrayGetValueAtIndex(self.services.as_ptr(), *index) };
                // SAFETY: `service` is a live HID service client.
                let event = Cf::owned(unsafe {
                    IOHIDServiceClientCopyEvent(service, HID_EVENT_TYPE_TEMPERATURE, 0, 0)
                })?;
                // SAFETY: `event` is a live temperature event.
                let celsius =
                    unsafe { IOHIDEventGetFloatValue(event.as_ptr(), HID_TEMPERATURE_LEVEL_FIELD) };
                (1.0..150.0).contains(&celsius).then_some(celsius)
            })
            .collect::<Vec<_>>();
        (!readings.is_empty())
            .then(|| (readings.iter().sum::<f64>() / readings.len() as f64).round() as i16)
    }
}

/// The highest `Device Utilization %` any GPU reports.
fn gpu_utilization() -> Option<u8> {
    // SAFETY: the class name is NUL-terminated; the matching dictionary is consumed below.
    let matching = unsafe { IOServiceMatching(c"IOAccelerator".as_ptr()) };
    if matching.is_null() {
        return None;
    }
    let mut iterator = 0;
    // SAFETY: consumes `matching` and writes an owned iterator on success.
    if unsafe { IOServiceGetMatchingServices(IO_MAIN_PORT_DEFAULT, matching, &mut iterator) } != 0 {
        return None;
    }
    let iterator = IoHandle(iterator);
    let key = Cf::string("Device Utilization %")?;
    let mut highest = None::<u8>;
    loop {
        // SAFETY: `iterator` is live; each returned object is owned below.
        let service = unsafe { IOIteratorNext(iterator.0) };
        if service == 0 {
            break;
        }
        let service = IoHandle(service);
        let Some(statistics) = registry_property(service.0, "PerformanceStatistics") else {
            continue;
        };
        // SAFETY: the type check guards the dictionary lookup.
        let utilization = unsafe {
            (CFGetTypeID(statistics.as_ptr()) == CFDictionaryGetTypeID())
                .then(|| CFDictionaryGetValue(statistics.as_ptr(), key.as_ptr()))
        };
        if let Some(value) = utilization.and_then(cf_integer) {
            let value = value.clamp(0, 100) as u8;
            highest = Some(highest.map_or(value, |current| current.max(value)));
        }
    }
    highest
}

fn battery() -> Option<BatteryReading> {
    // SAFETY: the class name is NUL-terminated; the matching dictionary is consumed below.
    let matching = unsafe { IOServiceMatching(c"AppleSmartBattery".as_ptr()) };
    if matching.is_null() {
        return None;
    }
    // SAFETY: consumes `matching`; a nonzero result is owned below.
    let service = unsafe { IOServiceGetMatchingService(IO_MAIN_PORT_DEFAULT, matching) };
    if service == 0 {
        return None;
    }
    let service = IoHandle(service);
    let read = |key| registry_property(service.0, key).and_then(|value| cf_integer(value.as_ptr()));
    let current = read("CurrentCapacity")?;
    let maximum = read("MaxCapacity").filter(|maximum| *maximum > 0)?;
    Some(BatteryReading {
        percent: (current * 100 / maximum).clamp(0, 100) as u8,
        charging: read("IsCharging").is_some_and(|value| value != 0),
        external_power: read("ExternalConnected").is_some_and(|value| value != 0),
    })
}

fn sysctl_value<T: Copy>(name: &CStr) -> Option<T> {
    let mut value = std::mem::MaybeUninit::<T>::uninit();
    let mut size = std::mem::size_of::<T>();
    // SAFETY: the buffer is exactly `size` bytes and sysctl writes at most that many.
    let ret = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            value.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    // SAFETY: a successful call that filled the whole value initialized it.
    (ret == 0 && size == std::mem::size_of::<T>()).then(|| unsafe { value.assume_init() })
}

fn host_port() -> libc::mach_port_t {
    static PORT: OnceLock<libc::mach_port_t> = OnceLock::new();
    // libc marks the mach bindings deprecated in favor of the mach2 crate; two calls do
    // not justify a new dependency.
    #[allow(deprecated)]
    // SAFETY: mach_host_self has no preconditions; the send right is cached for the process.
    *PORT.get_or_init(|| unsafe { libc::mach_host_self() })
}

fn cpu_ticks() -> Option<CpuTicks> {
    let mut info = std::mem::MaybeUninit::<libc::host_cpu_load_info>::zeroed();
    let mut count = libc::HOST_CPU_LOAD_INFO_COUNT;
    // SAFETY: `info` is a host_cpu_load_info buffer and `count` its size in integers.
    let ret = unsafe {
        libc::host_statistics(
            host_port(),
            libc::HOST_CPU_LOAD_INFO,
            info.as_mut_ptr().cast(),
            &mut count,
        )
    };
    if ret != libc::KERN_SUCCESS {
        return None;
    }
    // SAFETY: host_statistics succeeded and the buffer started zeroed.
    let ticks = unsafe { info.assume_init() }.cpu_ticks.map(u64::from);
    let busy = ticks[libc::CPU_STATE_USER as usize]
        + ticks[libc::CPU_STATE_SYSTEM as usize]
        + ticks[libc::CPU_STATE_NICE as usize];
    Some(CpuTicks {
        busy,
        total: busy + ticks[libc::CPU_STATE_IDLE as usize],
    })
}

/// Matches Activity Monitor's "Memory Used": app memory, wired and compressed pages.
fn memory_gauge() -> Option<ResourceGauge> {
    let total = sysctl_value::<u64>(c"hw.memsize")?;
    let mut stats = std::mem::MaybeUninit::<libc::vm_statistics64>::zeroed();
    let mut count = libc::HOST_VM_INFO64_COUNT;
    // SAFETY: `stats` is a vm_statistics64 buffer and `count` is its size in integers.
    let ret = unsafe {
        libc::host_statistics64(
            host_port(),
            libc::HOST_VM_INFO64,
            stats.as_mut_ptr().cast(),
            &mut count,
        )
    };
    if ret != libc::KERN_SUCCESS {
        return None;
    }
    // SAFETY: host_statistics64 succeeded and the buffer started zeroed.
    let stats = unsafe { stats.assume_init() };
    // SAFETY: sysconf has no preconditions.
    let page_size = u64::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).ok()?;
    let app_pages =
        u64::from(stats.internal_page_count).saturating_sub(u64::from(stats.purgeable_count));
    let used_pages =
        app_pages + u64::from(stats.wire_count) + u64::from(stats.compressor_page_count);
    Some(ResourceGauge::new(
        used_pages.saturating_mul(page_size),
        total,
    ))
}

fn swap_gauge() -> Option<ResourceGauge> {
    let usage = sysctl_value::<libc::xsw_usage>(c"vm.swapusage")?;
    Some(ResourceGauge::new(usage.xsu_used, usage.xsu_total))
}

fn disk_gauge(path: &CStr) -> Option<ResourceGauge> {
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::zeroed();
    // SAFETY: `path` is NUL-terminated and `stats` is a statvfs buffer.
    if unsafe { libc::statvfs(path.as_ptr(), stats.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: statvfs succeeded.
    let stats = unsafe { stats.assume_init() };
    let block = stats.f_frsize;
    let total = u64::from(stats.f_blocks).saturating_mul(block);
    let available = u64::from(stats.f_bavail).saturating_mul(block);
    (total > 0).then(|| ResourceGauge::new(total.saturating_sub(available), total))
}

/// Sums 64-bit byte counters over non-loopback interfaces from the routing table.
fn network_bytes() -> Option<NetworkBytes> {
    let mut mib = [libc::CTL_NET, libc::PF_ROUTE, 0, 0, libc::NET_RT_IFLIST2, 0];
    let mut size = 0;
    // SAFETY: a null buffer asks sysctl for the required size.
    let ret = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            mib.len() as u32,
            std::ptr::null_mut(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if ret != 0 || size == 0 {
        return None;
    }
    let mut buffer = vec![0_u8; size];
    // SAFETY: the buffer holds `size` bytes and sysctl updates `size` to what it wrote.
    let ret = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            mib.len() as u32,
            buffer.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };
    if ret != 0 {
        return None;
    }
    let header_size = std::mem::size_of::<libc::if_msghdr2>();
    let mut totals = NetworkBytes::default();
    let mut offset = 0;
    while offset + 4 <= size {
        let length = usize::from(u16::from_ne_bytes([buffer[offset], buffer[offset + 1]]));
        if length == 0 {
            break;
        }
        let message_type = i32::from(buffer[offset + 3]);
        if message_type == libc::RTM_IFINFO2 && offset + header_size <= size {
            // SAFETY: the range holds a whole if_msghdr2; read_unaligned tolerates packing.
            let header = unsafe {
                std::ptr::read_unaligned(buffer[offset..].as_ptr().cast::<libc::if_msghdr2>())
            };
            if header.ifm_flags & libc::IFF_LOOPBACK == 0 {
                totals.received = totals.received.wrapping_add(header.ifm_data.ifi_ibytes);
                totals.sent = totals.sent.wrapping_add(header.ifm_data.ifi_obytes);
            }
        }
        offset += length;
    }
    Some(totals)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn samples_host_resources() {
        let usage = HostResourceSampler::new().sample().expect("host resources");
        assert!(usage.memory.total > 0);
        assert!(usage.memory.used > 0);
        assert!(usage.disk.total > 0);
        let ticks = usage.cpu_ticks.expect("cpu ticks");
        assert!(ticks.total >= ticks.busy && ticks.total > 0);
        assert!(usage.network.is_some());
    }
}
