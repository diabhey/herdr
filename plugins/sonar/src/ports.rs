//! What each port usually is, in plain words.

use crate::model::Port;
use std::net::Ipv4Addr;

pub struct Note {
    pub text: &'static str,
    /// Risky to leave open on a home network.
    pub review: bool,
}

/// Ports that smart-home devices take commands on and that nmap's top-1,000
/// list leaves out. Scans shallower than every port also check these, so a
/// speaker or TV shows its control port in the grid.
pub const CONTROL: &[(u16, &str)] = &[
    (1400, "sonos"),
    (1925, "philips-tv"),
    (1926, "philips-tv"),
    (3001, "webos-tls"),
    (8060, "roku-ecp"),
];

pub fn note(number: u16) -> Option<Note> {
    let (text, review) = match number {
        21 => ("FTP file transfer. Sends passwords unencrypted.", true),
        22 => ("SSH remote login.", false),
        23 => ("Telnet remote login. Sends everything unencrypted.", true),
        25 => ("SMTP mail delivery.", false),
        53 => ("DNS. Answers name lookups for the network.", false),
        80 => (
            "Web page over plain HTTP, usually a settings or admin page.",
            false,
        ),
        88 => ("Kerberos sign-in service.", false),
        111 => ("RPC port mapper, used by NFS file sharing.", false),
        139 => ("Windows file sharing (NetBIOS).", false),
        443 => ("Web page over HTTPS.", false),
        445 => ("SMB file sharing.", false),
        515 => ("LPD print sharing.", false),
        548 => ("AFP, the older Apple file sharing.", false),
        554 => ("RTSP video stream, common on cameras.", false),
        631 => ("IPP printing.", false),
        1400 => (
            "Sonos speaker control (UPnP). Anything on the network can play, stop or change the volume, with no password.",
            false,
        ),
        1883 => (
            "MQTT, messaging for smart-home devices. Often has no password.",
            true,
        ),
        1925 | 1926 => ("Philips TV remote control (JointSpace).", false),
        2049 => ("NFS file sharing.", false),
        3000 => ("Often a development web server.", false),
        3001 => ("LG webOS TV remote control over TLS.", false),
        3283 => ("Apple Remote Desktop.", false),
        3306 => ("MySQL database.", true),
        3389 => ("Windows Remote Desktop.", true),
        5000 => (
            "AirPlay Receiver on a Mac. On other devices, often a web app or UPnP.",
            false,
        ),
        5432 => ("PostgreSQL database.", true),
        5900 => ("Screen sharing (VNC).", true),
        6379 => ("Redis database. Has no password by default.", true),
        7000 => ("AirPlay Receiver on a Mac.", false),
        8008 => ("Chromecast or another web service.", false),
        8009 => ("Chromecast control.", false),
        8060 => (
            "Roku remote control (ECP). Takes commands with no password.",
            false,
        ),
        8080 => (
            "Web page on an alternate port, often an admin page or proxy.",
            false,
        ),
        8443 => ("Web admin page over HTTPS.", false),
        9100 => (
            "Raw printing (JetDirect). Anything sent here gets printed.",
            false,
        ),
        27017 => ("MongoDB database.", true),
        32400 => ("Plex media server.", false),
        49152 => (
            "UPnP on most routers. A system service on Apple devices.",
            false,
        ),
        62078 => (
            "iPhone and iPad sync. Finder uses it for Wi-Fi sync.",
            false,
        ),
        _ => return None,
    };
    Some(Note { text, review })
}

pub fn needs_review(number: u16) -> bool {
    note(number).is_some_and(|note| note.review)
}

/// A browser URL for ports that serve web pages.
pub fn url(address: Ipv4Addr, port: &Port) -> Option<String> {
    let tls = port.service.starts_with("ssl/") || matches!(port.number, 443 | 8443);
    let web = port.service.contains("http") || matches!(port.number, 80 | 443 | 8080 | 8443);
    web.then(|| {
        let scheme = if tls { "https" } else { "http" };
        format!("{scheme}://{address}:{}", port.number)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn port(number: u16, service: &str) -> Port {
        Port {
            number,
            service: service.to_owned(),
            detected: String::new(),
        }
    }

    #[test]
    fn web_ports_get_a_url_with_the_right_scheme() {
        let router = Ipv4Addr::new(192, 168, 50, 1);
        assert_eq!(
            url(router, &port(80, "http")).as_deref(),
            Some("http://192.168.50.1:80")
        );
        assert_eq!(
            url(router, &port(8443, "ssl/https-alt")).as_deref(),
            Some("https://192.168.50.1:8443")
        );
        assert_eq!(
            url(router, &port(9000, "ssl/http")).as_deref(),
            Some("https://192.168.50.1:9000")
        );
        assert_eq!(url(router, &port(62078, "tcpwrapped")), None);
    }

    #[test]
    fn unencrypted_logins_are_flagged() {
        assert!(needs_review(23));
        assert!(!needs_review(443));
        assert!(!needs_review(40000));
    }
}
