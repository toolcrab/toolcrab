//! Prints the server info, the sinks and sources (volume, raw channel volumes, run state), the
//! playing streams and the record streams. Read-only.

#[cfg(unix)]
fn main() {
    if let Err(e) = list::run() {
        eprintln!("list: {e}");
        std::process::exit(1);
    }
}

#[cfg(not(unix))]
fn main() {
    println!("list: unsupported on this platform (needs a Unix socket)");
}

#[cfg(unix)]
mod list {
    use pulse_native::{ChannelVolume, Error, Result};

    pub fn run() -> Result<()> {
        let mut conn = match pulse_native::connect("pulse-native list") {
            Ok(c) => c,
            Err(Error::NoServer(_)) => {
                println!("No PulseAudio / pipewire-pulse server found.");
                return Ok(());
            }
            Err(e) => return Err(e),
        };
        let info = conn.server_info()?;
        println!(
            "server: {} {} (protocol {})",
            info.server_name.as_deref().unwrap_or("?"),
            info.server_version.as_deref().unwrap_or("?"),
            conn.protocol_version()
        );
        let default_sink = info.default_sink_name.unwrap_or_default();
        let default_source = info.default_source_name.unwrap_or_default();

        println!("\nsinks:");
        for s in conn.sinks()? {
            let mark = if s.name == default_sink { '*' } else { ' ' };
            println!(
                "{mark} #{} {} {} {:?}{}",
                s.index,
                s.description.as_deref().unwrap_or(&s.name),
                percent(&s.volume),
                s.state,
                if s.muted { " muted" } else { "" }
            );
        }

        println!("\nsources:");
        for s in conn.sources()? {
            let mark = if s.name == default_source { '*' } else { ' ' };
            let monitor = s
                .monitor_of_sink
                .map_or(String::new(), |i| format!(" (monitor of sink #{i})"));
            println!(
                "{mark} #{} {} {} {:?}{}{monitor}",
                s.index,
                s.description.as_deref().unwrap_or(&s.name),
                percent(&s.volume),
                s.state,
                if s.muted { " muted" } else { "" }
            );
        }

        println!("\nsource outputs:");
        for o in conn.source_outputs()? {
            println!(
                "  #{} {} ({}) pid {} on source #{}{}",
                o.index,
                o.properties.application_name().unwrap_or("?"),
                o.name,
                o.properties
                    .process_id()
                    .or(o.properties.security_pid())
                    .map_or("?".into(), |p| p.to_string()),
                o.source,
                if o.corked { " corked" } else { "" }
            );
        }

        println!("\nsink inputs:");
        for i in conn.sink_inputs()? {
            println!(
                "  #{} {} pid {} on sink #{} {}{}",
                i.index,
                i.properties.application_name().unwrap_or(&i.name),
                i.properties
                    .process_id()
                    .map_or("?".into(), |p| p.to_string()),
                i.sink,
                percent(&i.volume),
                if i.muted { " muted" } else { "" }
            );
        }
        Ok(())
    }

    /// The loudest channel in percent, then every channel's raw volume.
    fn percent(v: &ChannelVolume) -> String {
        let raw: Vec<String> = v.0.iter().map(|v| v.0.to_string()).collect();
        format!("{:.0}% [{}]", v.max().percent(), raw.join(" "))
    }
}
