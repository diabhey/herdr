//! A scan, run off the UI thread. Progress comes back as [`Update`] messages.
//!
//! Each device is scanned in two passes. The first finds its open ports, which
//! takes seconds on a device that answers. The second asks each open port what
//! runs there, which takes most of a minute. Every device gets its first pass
//! before any second pass starts, so the grid fills in early.

use crate::model::{Depth, Port};
use crate::network::{self, Network, Vendors};
use crate::nmap::{self, Canceller, HostScan, Stop};
use crate::reach::{self, Reach};
use std::collections::VecDeque;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::mpsc::Sender;
use std::sync::{Condvar, Mutex, PoisonError};

/// Devices scanned at once. More than this and home routers start dropping probes.
const PARALLEL_DEVICES: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Target {
    /// Find every device on the network, then scan each one.
    Network,
    /// Rescan one device from the last sweep.
    Device(Ipv4Addr),
}

pub struct Found {
    pub address: Ipv4Addr,
    pub mac: String,
    pub vendor: String,
}

pub enum Update {
    Network(Network),
    /// The sweep finished; these are the devices about to be scanned.
    Found(Vec<Found>),
    Started(Ipv4Addr),
    /// The first pass found this device's open ports. `Finished` follows.
    Ports(Ipv4Addr, HostScan),
    /// The device is done. Carries what service detection learned about its
    /// open ports, or the sentence to show if either pass failed.
    Finished(Ipv4Addr, Result<Vec<Port>, String>),
    /// The scan is over. Carries the reason if it couldn't run.
    Done(Option<String>),
    /// A port ping came back. Independent of any scan.
    Pinged(Ipv4Addr, u16, Reach),
}

/// Start a scan on a background thread. The last message is always `Done`.
pub fn start(depth: Depth, target: Target, updates: Sender<Update>) -> Canceller {
    let canceller = Canceller::default();
    let worker = canceller.clone();
    std::thread::spawn(move || {
        let error = run(depth, target, &updates, &worker).err();
        let _ = updates.send(Update::Done(error));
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

    let addresses: Vec<Ipv4Addr> = match target {
        Target::Network => {
            match nmap::run(&binary, &["-sn", "-T4", &network.cidr()], canceller) {
                Ok(_) => {}
                Err(Stop::Cancelled) => return Ok(()),
                Err(Stop::Failed(message)) => return Err(message),
            }
            let vendors = Vendors::load(&binary);
            let found: Vec<Found> = network::neighbours(&network)
                .map_err(|error| format!("{error:#}"))?
                .into_iter()
                .map(|neighbour| Found {
                    vendor: vendors.lookup(&neighbour.mac),
                    address: neighbour.address,
                    mac: neighbour.mac,
                })
                .collect();
            let addresses = found.iter().map(|device| device.address).collect();
            let _ = updates.send(Update::Found(found));
            addresses
        }
        Target::Device(address) if network.contains(address) => vec![address],
        Target::Device(address) => {
            return Err(format!(
                "{address} isn't on {}. Press s to scan this network.",
                network.cidr()
            ));
        }
    };

    drain(
        PARALLEL_DEVICES,
        addresses.into_iter().map(Job::Ports).collect(),
        || canceller.stopped(),
        |job| run_job(job, &binary, depth, updates, canceller),
    );
    Ok(())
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
                Ok(scan) => {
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

/// Jobs waiting for a thread, and how many threads are running one.
struct Queue {
    waiting: VecDeque<Job>,
    running: usize,
}

/// Run jobs on `threads` threads until none are left or `stopped` says to
/// quit. A job's follow-up joins the back of the queue, behind every job that
/// was already waiting.
fn drain(
    threads: usize,
    jobs: VecDeque<Job>,
    stopped: impl Fn() -> bool + Sync,
    run_job: impl Fn(Job) -> Option<Job> + Sync,
) {
    let queue = Mutex::new(Queue {
        waiting: jobs,
        running: 0,
    });
    // Signalled whenever a job ends, since that can add a job or end the scan.
    let job_ended = Condvar::new();
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                loop {
                    let job = {
                        let mut queue = queue.lock().unwrap_or_else(PoisonError::into_inner);
                        loop {
                            if stopped() {
                                return;
                            }
                            if let Some(job) = queue.waiting.pop_front() {
                                queue.running += 1;
                                break job;
                            }
                            // Nothing waiting and nobody left to add more.
                            if queue.running == 0 {
                                return;
                            }
                            queue = job_ended
                                .wait(queue)
                                .unwrap_or_else(PoisonError::into_inner);
                        }
                    };
                    let follow_up = run_job(job);
                    let mut queue = queue.lock().unwrap_or_else(PoisonError::into_inner);
                    queue.running -= 1;
                    queue.waiting.extend(follow_up);
                    drop(queue);
                    job_ended.notify_all();
                }
            });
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
