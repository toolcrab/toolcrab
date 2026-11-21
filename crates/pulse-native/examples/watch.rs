//! Subscribes to every change on the server and prints the events for 30 seconds (or until
//! Ctrl-C). Read-only.

#[cfg(unix)]
fn main() {
    if let Err(e) = watch::run() {
        eprintln!("watch: {e}");
        std::process::exit(1);
    }
}

#[cfg(not(unix))]
fn main() {
    println!("watch: unsupported on this platform (needs a Unix socket)");
}

#[cfg(unix)]
mod watch {
    use std::time::{Duration, Instant};

    use pulse_native::{Error, Event, Result, SubscriptionMask};

    const RUN_FOR: Duration = Duration::from_secs(30);

    pub fn run() -> Result<()> {
        let mut conn = match pulse_native::connect("pulse-native watch") {
            Ok(c) => c,
            Err(Error::NoServer(_)) => {
                println!("No PulseAudio / pipewire-pulse server found.");
                return Ok(());
            }
            Err(e) => return Err(e),
        };
        conn.subscribe(SubscriptionMask::ALL)?;
        println!(
            "watching for {} s; change a volume or start a player",
            RUN_FOR.as_secs()
        );
        let end = Instant::now() + RUN_FOR;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            match conn.next_event_timeout(left)? {
                Some(Event::Subscription(e)) => {
                    println!("{:?} {:?} #{}", e.kind, e.facility, e.index)
                }
                Some(other) => println!("{other:?}"),
                None => return Ok(()),
            }
        }
    }
}
