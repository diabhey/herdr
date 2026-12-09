//! A port ping: one TCP connection attempt, to see whether this Mac can reach
//! a port right now. No nmap involved, so it answers in milliseconds.

use std::io::ErrorKind;
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant};

/// How long to wait for a reply before calling the port silent.
pub const TIMEOUT: Duration = Duration::from_secs(2);

/// What one connection attempt found.
#[derive(Clone, Debug, PartialEq)]
pub enum Reach {
    /// Something accepted the connection.
    Answered(Duration),
    /// The device replied that nothing listens there.
    Refused(Duration),
    /// No reply before the timeout: a firewall dropped it, or the device is asleep or gone.
    Silent,
    /// The connection couldn't be attempted, with the system's reason.
    Failed(String),
}

impl Reach {
    /// One clause for the detail panel, such as "answered in 4 ms".
    pub fn describe(&self) -> String {
        match self {
            Reach::Answered(took) => format!("answered in {}", milliseconds(*took)),
            Reach::Refused(took) => format!(
                "refused in {}, so nothing is listening",
                milliseconds(*took)
            ),
            Reach::Silent => format!(
                "no reply in {} s, so a firewall dropped it or the device is asleep",
                TIMEOUT.as_secs()
            ),
            Reach::Failed(reason) => format!("couldn't connect: {reason}"),
        }
    }

    pub fn answered(&self) -> bool {
        matches!(self, Reach::Answered(_))
    }
}

fn milliseconds(took: Duration) -> String {
    match took.as_millis() {
        0 => "under 1 ms".to_owned(),
        millis => format!("{millis} ms"),
    }
}

/// Try one TCP connection and say what happened. Blocks for up to `timeout`.
pub fn probe(address: SocketAddr, timeout: Duration) -> Reach {
    let started = Instant::now();
    match TcpStream::connect_timeout(&address, timeout) {
        Ok(_) => Reach::Answered(started.elapsed()),
        Err(error) => match error.kind() {
            ErrorKind::ConnectionRefused => Reach::Refused(started.elapsed()),
            ErrorKind::TimedOut | ErrorKind::WouldBlock => Reach::Silent,
            _ => Reach::Failed(error.to_string()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn a_listening_port_answers_and_a_closed_one_refuses() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        assert!(probe(address, TIMEOUT).answered());

        // Nothing listens on the port once the listener is gone.
        drop(listener);
        assert!(matches!(probe(address, TIMEOUT), Reach::Refused(_)));
    }

    #[test]
    fn each_outcome_reads_as_a_plain_clause() {
        assert_eq!(
            Reach::Answered(Duration::from_millis(4)).describe(),
            "answered in 4 ms"
        );
        assert_eq!(
            Reach::Answered(Duration::from_micros(300)).describe(),
            "answered in under 1 ms"
        );
        assert_eq!(
            Reach::Refused(Duration::from_millis(2)).describe(),
            "refused in 2 ms, so nothing is listening"
        );
        assert!(Reach::Silent.describe().starts_with("no reply in 2 s"));
    }
}
