//! A scan, run off the UI thread. Progress comes back as [`Update`] messages.
//!
//! A network scan reports each device the moment it shows up and starts on its
//! ports straight away, while the sweep for more devices is still running.
//!
//! Each device is scanned in two passes. The first finds its open ports, which
//! takes seconds on a device that answers. The second asks each open port what
//! runs there, which takes most of a minute. First passes go ahead of second
//! passes in the queue, so the grid fills in early.

use crate::model::{Depth, Port};
use crate::network::{self, Network, Vendors};
use crate::nmap::{self, Canceller, HostScan, Stop};
use crate::ports;
use crate::reach::{self, Reach};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::mpsc::Sender;
use std::sync::{Condvar, Mutex, PoisonError};
use std::time::Duration;

/// Devices scanned at once. More than this and home routers start dropping probes.
const PARALLEL_DEVICES: usize = 4;
/// How often to look for new devices while the sweep runs.
const LOOK_EVERY: Duration = Duration::from_millis(300);

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Target {
    /// Find every device on the network, then scan each one.
    Network,
    /// Rescan one device from the last sweep.
    Device(Ipv4Addr),
}

#[derive(Serialize, Deserialize)]
pub struct Found {
    pub address: Ipv4Addr,
    pub mac: String,
    pub vendor: String,
}

/// Scans run in a background process write these to a log, one JSON object
/// per line, and the grid reads them back.
#[derive(Serialize, Deserialize)]
pub enum Update {
    /// The first message of a scan. A grid that opens while the scan runs
    /// learns from it what the scan is doing.
    Began(Depth, Target),
    Network(Network),
    /// A device showed up on the network. Its port scan is already queued.
    Seen(Found),
    /// The sweep is over. These are all the devices on the network, so any
    /// other device on screen has left.
    Swept(Vec<Ipv4Addr>),
    Started(Ipv4Addr),
    /// The first pass found this device's open ports. `Finished` follows.
    Ports(Ipv4Addr, HostScan),
    /// The device is done. Carries what service detection learned about its
    /// open ports, or the sentence to show if either pass failed.
    Finished(Ipv4Addr, Result<Vec<Port>, String>),
    /// The scan is over. Carries the reason if it couldn't run, and whether
    /// someone stopped it.
    Done {
        error: Option<String>,
        stopped: bool,
    },
    /// A port ping came back. Independent of any scan, so never logged.
    #[serde(skip)]
    Pinged(Ipv4Addr, u16, Reach),
}

/// Start a scan on a background thread. The first message is always
/// `Began` and the last is always `Done`.
pub fn start(depth: Depth, target: Target, updates: Sender<Update>) -> Canceller {
    let canceller = Canceller::default();
    let worker = canceller.clone();
    std::thread::spawn(move || {
        let _ = updates.send(Update::Began(depth, target));
        let error = run(depth, target, &updates, &worker).err();
        let _ = updates.send(Update::Done {
            error,
            stopped: worker.stopped(),
        });
    });
    canceller
}

/// Ping one port on a background thread and report it as `Update::Pinged`.
pub fn ping(address: Ipv4Addr, port: u16, updates: Sender<Update>) {
    std::thread::spawn(move || {
        let reach = reach::probe(SocketAddr::from((address, port)), reach::TIMEOUT);
        let _ = updates.send(Update::Pinged(address, port, reach));
    });
}

fn run(
    depth: Depth,
    target: Target,
    updates: &Sender<Update>,
    canceller: &Canceller,
) -> Result<(), String> {
    let binary =
        nmap::binary().ok_or("nmap isn't installed. Run `brew install nmap`, then scan again.")?;
    let network = network::detect().map_err(|error| format!("{error:#}"))?;
    let _ = updates.send(Update::Network(network.clone()));
    let stopped = || canceller.stopped();
    let work = |job| run_job(job, &binary, depth, updates, canceller);

    match target {
        Target::Network => {
            let pool = Pool::new(VecDeque::new());
            std::thread::scope(|scope| {
                for _ in 0..PARALLEL_DEVICES {
                    scope.spawn(|| pool.work(&stopped, &work));
                }
                let swept = sweep(&binary, &network, updates, canceller, &pool);
                // The scan threads wait for more devices until the pool closes.
                pool.close();
                swept
            })
        }
        Target::Device(address) if network.contains(address) => {
            drain(
                PARALLEL_DEVICES,
                VecDeque::from([Job::Ports(address)]),
                stopped,
                work,
            );
            Ok(())
        }
        Target::Device(address) => Err(format!(
            "{address} isn't on {}. Press s to scan this network.",
            network.cidr()
        )),
    }
}

/// Find every device on the network, reporting and queueing each one the
/// moment it shows up.
///
/// Without root nmap can't send ARP itself, but each probe of its ping sweep
/// makes the kernel resolve the address. So while the sweep runs, this reads
/// the ARP table over and over and picks out the new arrivals.
fn sweep(
    binary: &Path,
    network: &Network,
    updates: &Sender<Update>,
    canceller: &Canceller,
    pool: &Pool,
) -> Result<(), String> {
    let vendors = Vendors::load(binary);
    let cidr = network.cidr();
    let mut seen: Vec<Ipv4Addr> = Vec::new();
    let outcome = std::thread::scope(|scope| {
        let pings = scope.spawn(|| nmap::run(binary, &["-sn", "-T4", &cidr], canceller));
        loop {
            // Read the table once more after the sweep ends, to catch the last replies.
            let last_look = pings.is_finished();
            let neighbours = match network::neighbours(network) {
                Ok(neighbours) => neighbours,
                Err(error) => {
                    canceller.stop();
                    return Err(Stop::Failed(format!("{error:#}")));
                }
            };
            for neighbour in neighbours {
                if seen.contains(&neighbour.address) {
                    continue;
                }
                seen.push(neighbour.address);
                let _ = updates.send(Update::Seen(Found {
                    vendor: vendors.lookup(&neighbour.mac),
                    address: neighbour.address,
                    mac: neighbour.mac,
                }));
                pool.add(Job::Ports(neighbour.address));
            }
            if last_look {
                break;
            }
            std::thread::sleep(LOOK_EVERY);
        }
        pings
            .join()
            .unwrap_or_else(|_| Err(Stop::Failed("The device sweep crashed.".to_owned())))
            .map(|_| ())
    });
    match outcome {
        Ok(()) => {
            let _ = updates.send(Update::Swept(seen));
            Ok(())
        }
        Err(Stop::Cancelled) => Ok(()),
        Err(Stop::Failed(message)) => {
            // Port scans may already be running; a failed sweep ends them too.
            canceller.stop();
            Err(message)
        }
    }
}

#[derive(Debug, PartialEq)]
enum Job {
    /// First pass on a device.
    Ports(Ipv4Addr),
    /// Second pass on a device, with the ports its first pass found open.
    Identify(Ipv4Addr, Vec<u16>),
}

/// Run one job and report it. A first pass that finds open ports hands back
/// the second pass for the same device.
fn run_job(
    job: Job,
    binary: &Path,
    depth: Depth,
    updates: &Sender<Update>,
    canceller: &Canceller,
) -> Option<Job> {
    match job {
        Job::Ports(address) => {
            let _ = updates.send(Update::Started(address));
            match nmap::scan_ports(binary, address, depth, canceller) {
                Ok(mut scan) => {
                    if depth != Depth::All {
                        add_control_ports(address, &mut scan);
                    }
                    let open: Vec<u16> = scan.ports.iter().map(|port| port.number).collect();
                    let _ = updates.send(Update::Ports(address, scan));
                    if open.is_empty() {
                        let _ = updates.send(Update::Finished(address, Ok(Vec::new())));
                        return None;
                    }
                    Some(Job::Identify(address, open))
                }
                Err(Stop::Cancelled) => None,
                Err(Stop::Failed(message)) => {
                    let failure = format!("Scan failed. {message}");
                    let _ = updates.send(Update::Finished(address, Err(failure)));
                    None
                }
            }
        }
        Job::Identify(address, open) => {
            match nmap::identify_ports(binary, address, &open, canceller) {
                Ok(ports) => {
                    let _ = updates.send(Update::Finished(address, Ok(ports)));
                }
                Err(Stop::Cancelled) => {}
                Err(Stop::Failed(message)) => {
                    let failure =
                        format!("Couldn't identify what runs on the open ports. {message}");
                    let _ = updates.send(Update::Finished(address, Err(failure)));
                }
            }
            None
        }
    }
}

/// How long to wait on each control port. They answer at once on a device
/// that has them, and a silent one shouldn't hold up the scan.
const CONTROL_TIMEOUT: Duration = Duration::from_secs(1);

/// Check the control ports the depth leaves out, all at once, and add the
/// ones that answer. nmap can't do this: `--top-ports` with `-p` picks the
/// top ports from inside the `-p` list instead of adding to it.
fn add_control_ports(address: Ipv4Addr, scan: &mut HostScan) {
    let missing: Vec<(u16, &str)> = ports::CONTROL
        .iter()
        .copied()
        .filter(|(number, _)| !scan.ports.iter().any(|port| port.number == *number))
        .collect();
    let replies: Vec<(u16, &str, Reach)> = std::thread::scope(|scope| {
        let probes: Vec<_> = missing
            .iter()
            .map(|&(number, service)| {
                scope.spawn(move || {
                    let target = SocketAddr::from((address, number));
                    (number, service, reach::probe(target, CONTROL_TIMEOUT))
                })
            })
            .collect();
        probes
            .into_iter()
            .filter_map(|probe| probe.join().ok())
            .collect()
    });
    merge_control_ports(scan, replies);
}

fn merge_control_ports(scan: &mut HostScan, replies: Vec<(u16, &str, Reach)>) {
    for (number, service, reply) in replies {
        match reply {
            Reach::Answered(_) => {
                scan.answered = true;
                scan.ports.push(Port {
                    number,
                    service: service.to_owned(),
                    detected: String::new(),
                });
            }
            Reach::Refused(_) => scan.answered = true,
            Reach::Silent | Reach::Failed(_) => {}
        }
    }
    scan.ports.sort_by_key(|port| port.number);
}

/// Jobs waiting for a thread, and how many threads are running one.
struct Queue {
    waiting: VecDeque<Job>,
    running: usize,
    /// More jobs may still arrive from outside, so idle threads should wait.
    open: bool,
}

impl Queue {
    /// First passes go ahead of every waiting second pass, so a device that
    /// shows up late still gets its ports on the grid before the slow work.
    fn add(&mut self, job: Job) {
        let position = match job {
            Job::Ports(_) => self
                .waiting
                .iter()
                .position(|waiting| matches!(waiting, Job::Identify(..)))
                .unwrap_or(self.waiting.len()),
            Job::Identify(..) => self.waiting.len(),
        };
        self.waiting.insert(position, job);
    }
}

/// The jobs of one scan, shared by its threads.
struct Pool {
    queue: Mutex<Queue>,
    /// Signalled when a job arrives or ends, or the pool closes.
    changed: Condvar,
}

impl Pool {
    /// A pool that stays open for more jobs until [`Pool::close`].
    fn new(jobs: VecDeque<Job>) -> Pool {
        Pool {
            queue: Mutex::new(Queue {
                waiting: jobs,
                running: 0,
                open: true,
            }),
            changed: Condvar::new(),
        }
    }

    fn add(&self, job: Job) {
        self.queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .add(job);
        self.changed.notify_all();
    }

    /// No more jobs will arrive from outside. Threads finish what is queued,
    /// follow-ups included, and then return.
    fn close(&self) {
        self.queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .open = false;
        self.changed.notify_all();
    }

    /// Run jobs until none are left and none can arrive, or `stopped` says to
    /// quit. A job's follow-up goes back into the queue.
    fn work(&self, stopped: &impl Fn() -> bool, run_job: &impl Fn(Job) -> Option<Job>) {
        loop {
            let job = {
                let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
                loop {
                    if stopped() {
                        return;
                    }
                    if let Some(job) = queue.waiting.pop_front() {
                        queue.running += 1;
                        break job;
                    }
                    // Nothing waiting and nobody left to add more.
                    if queue.running == 0 && !queue.open {
                        return;
                    }
                    queue = self
                        .changed
                        .wait(queue)
                        .unwrap_or_else(PoisonError::into_inner);
                }
            };
            let follow_up = run_job(job);
            let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
            queue.running -= 1;
            if let Some(job) = follow_up {
                queue.add(job);
            }
            drop(queue);
            self.changed.notify_all();
        }
    }
}

/// Run a fixed set of jobs on `threads` threads until none are left or
/// `stopped` says to quit.
fn drain(
    threads: usize,
    jobs: VecDeque<Job>,
    stopped: impl Fn() -> bool + Sync,
    run_job: impl Fn(Job) -> Option<Job> + Sync,
) {
    let pool = Pool::new(jobs);
    pool.close();
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| pool.work(&stopped, &run_job));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    fn address(last_octet: u8) -> Ipv4Addr {
        Ipv4Addr::new(192, 168, 50, last_octet)
    }

    /// Nine devices: odd ones have port 80 open, even ones have nothing.
    fn nine_devices() -> VecDeque<Job> {
        (1..=9).map(|octet| Job::Ports(address(octet))).collect()
    }

    fn pretend_scan(job: &Job) -> Option<Job> {
        match job {
            Job::Ports(device) if device.octets()[3] % 2 == 1 => {
                Some(Job::Identify(*device, vec![80]))
            }
            _ => None,
        }
    }

    #[test]
    fn answering_control_ports_join_the_scan_in_order() {
        let mut scan = HostScan {
            ports: vec![Port {
                number: 7000,
                service: "rtsp".to_owned(),
                detected: String::new(),
            }],
            ..HostScan::default()
        };
        merge_control_ports(
            &mut scan,
            vec![
                (1400, "sonos", Reach::Answered(Duration::from_millis(3))),
                (8060, "roku-ecp", Reach::Silent),
            ],
        );
        let numbers: Vec<u16> = scan.ports.iter().map(|port| port.number).collect();
        assert_eq!(numbers, [1400, 7000]);
        assert_eq!(scan.ports[0].service, "sonos");
        assert!(scan.answered);
    }

    #[test]
    fn every_first_pass_runs_before_any_second_pass() {
        let ran = Mutex::new(Vec::new());
        // One thread, so the order jobs ran in is the order they left the queue.
        drain(
            1,
            nine_devices(),
            || false,
            |job| {
                let follow_up = pretend_scan(&job);
                ran.lock().unwrap().push(job);
                follow_up
            },
        );
        let ran = ran.into_inner().unwrap();
        let (first_passes, second_passes) = ran.split_at(9);
        assert_eq!(first_passes, Vec::from(nine_devices()));
        assert_eq!(
            second_passes,
            [1, 3, 5, 7, 9].map(|octet| Job::Identify(address(octet), vec![80]))
        );
    }

    #[test]
    fn parallel_threads_run_every_job_once_and_then_finish() {
        let ran = Mutex::new(Vec::new());
        drain(
            PARALLEL_DEVICES,
            nine_devices(),
            || false,
            |job| {
                let follow_up = pretend_scan(&job);
                ran.lock().unwrap().push(job);
                follow_up
            },
        );
        let ran = ran.into_inner().unwrap();
        assert_eq!(ran.len(), 9 + 5, "{ran:?}");
        for octet in 1..=9 {
            assert!(ran.contains(&Job::Ports(address(octet))), "{ran:?}");
        }
        for octet in [1, 3, 5, 7, 9] {
            assert!(
                ran.contains(&Job::Identify(address(octet), vec![80])),
                "{ran:?}"
            );
        }
    }

    #[test]
    fn a_late_device_gets_its_first_pass_before_waiting_second_passes() {
        let mut queue = Queue {
            waiting: VecDeque::from([
                Job::Ports(address(1)),
                Job::Identify(address(2), vec![80]),
                Job::Identify(address(3), vec![80]),
            ]),
            running: 0,
            open: true,
        };
        queue.add(Job::Ports(address(9)));
        queue.add(Job::Identify(address(4), vec![80]));
        assert_eq!(
            Vec::from(queue.waiting),
            [
                Job::Ports(address(1)),
                Job::Ports(address(9)),
                Job::Identify(address(2), vec![80]),
                Job::Identify(address(3), vec![80]),
                Job::Identify(address(4), vec![80]),
            ]
        );
    }

    #[test]
    fn threads_wait_for_devices_that_show_up_later_until_the_pool_closes() {
        let ran = Mutex::new(Vec::new());
        let pool = Pool::new(VecDeque::new());
        std::thread::scope(|scope| {
            for _ in 0..PARALLEL_DEVICES {
                scope.spawn(|| {
                    pool.work(&|| false, &|job| {
                        let follow_up = pretend_scan(&job);
                        ran.lock().unwrap().push(job);
                        follow_up
                    })
                });
            }
            // The queue is empty between arrivals, and the threads must not leave.
            pool.add(Job::Ports(address(1)));
            std::thread::sleep(Duration::from_millis(30));
            pool.add(Job::Ports(address(3)));
            pool.close();
        });
        let ran = ran.into_inner().unwrap();
        assert_eq!(ran.len(), 4, "{ran:?}");
        for job in [
            Job::Ports(address(1)),
            Job::Identify(address(1), vec![80]),
            Job::Ports(address(3)),
            Job::Identify(address(3), vec![80]),
        ] {
            assert!(ran.contains(&job), "{ran:?}");
        }
    }

    #[test]
    fn stopping_leaves_the_rest_of_the_queue_unrun() {
        let stopped = AtomicBool::new(false);
        let ran = Mutex::new(Vec::new());
        let jobs: VecDeque<Job> = (1..=40).map(|octet| Job::Ports(address(octet))).collect();
        drain(
            PARALLEL_DEVICES,
            jobs,
            || stopped.load(Ordering::SeqCst),
            |job| {
                stopped.store(true, Ordering::SeqCst);
                ran.lock().unwrap().push(job);
                Some(Job::Identify(address(1), vec![80]))
            },
        );
        // Each thread can have taken one job before the stop was visible.
        let ran = ran.into_inner().unwrap();
        assert!(!ran.is_empty() && ran.len() <= PARALLEL_DEVICES, "{ran:?}");
        assert!(
            ran.iter().all(|job| matches!(job, Job::Ports(_))),
            "{ran:?}"
        );
    }
}
