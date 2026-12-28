//! Prints a live peak level for up to four playing streams for ten seconds.
//!
//! Each stream is recorded from its sink's monitor with
//! [`pulse_native::RecordParams::direct_on_input`], one connection per meter. Read-only: nothing
//! on the server is changed.

#[cfg(unix)]
fn main() {
    if let Err(e) = meters::run() {
        eprintln!("meters: {e}");
        std::process::exit(1);
    }
}

#[cfg(not(unix))]
fn main() {
    println!("meters: unsupported on this platform (needs a Unix socket)");
}

#[cfg(unix)]
mod meters {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::thread;
    use std::time::{Duration, Instant};

    use pulse_native::{
        Proplist, RecordParams, RecordStream, Result, SampleFormat, SampleSpec, SinkInputInfo,
        Source,
    };

    const MAX_METERS: usize = 4;
    const RUN_FOR: Duration = Duration::from_secs(10);
    const PRINT_EVERY: Duration = Duration::from_millis(500);
    const POLL: Duration = Duration::from_millis(100);
    const SPEC: SampleSpec = SampleSpec {
        format: SampleFormat::S16Le,
        channels: 1,
        rate: 32000,
    };

    struct Meter {
        input: u32,
        app: String,
        peak: Arc<AtomicU32>,
    }

    pub fn run() -> Result<()> {
        let mut conn = match pulse_native::connect("pulse-native meters") {
            Ok(c) => c,
            Err(pulse_native::Error::NoServer(_)) => {
                println!("No PulseAudio / pipewire-pulse server found.");
                return Ok(());
            }
            Err(e) => return Err(e),
        };
        let info = conn.server_info()?;
        println!(
            "server: {} {} (protocol {}, server offers {})",
            info.server_name.as_deref().unwrap_or("?"),
            info.server_version.as_deref().unwrap_or("?"),
            conn.protocol_version(),
            conn.server_protocol_version()
        );

        let inputs = conn.sink_inputs()?;
        let sinks = conn.sinks()?;
        if inputs.is_empty() {
            println!("No sink inputs: nothing is playing.");
            return Ok(());
        }
        for i in &inputs {
            println!(
                "input {} {} pid {} sink {}",
                i.index,
                app_name(i),
                i.properties
                    .process_id()
                    .map_or("?".into(), |p| p.to_string()),
                i.sink
            );
        }

        let mut meters = Vec::new();
        let mut readers = Vec::new();
        let stop = Arc::new(AtomicBool::new(false));
        for input in inputs.iter().take(MAX_METERS) {
            let Some(monitor) = sinks
                .iter()
                .find(|s| s.index == input.sink)
                .and_then(|s| s.monitor_source)
            else {
                println!(
                    "input {}: its sink has no monitor source, skipped",
                    input.index
                );
                continue;
            };
            let mut params = RecordParams::new(Source::Index(monitor), SPEC);
            params.direct_on_input = Some(input.index);
            params.fragment_size = SPEC.bytes_per_second().unwrap_or(64000) * 30 / 1000;
            params.adjust_latency = true;
            params
                .properties
                .set_str(Proplist::MEDIA_NAME, "peak meter");
            let mut stream = match pulse_native::connect("pulse-native meter")
                .and_then(|c| RecordStream::open(c, &params))
            {
                Ok(s) => s,
                Err(e) => {
                    println!("input {}: cannot record: {e}", input.index);
                    continue;
                }
            };
            let peak = Arc::new(AtomicU32::new(0));
            let shared = Arc::clone(&peak);
            let stop = Arc::clone(&stop);
            readers.push(thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    match stream.read_timeout(POLL) {
                        Ok(Some(chunk)) => {
                            shared.fetch_max(chunk_peak(&chunk), Ordering::Relaxed);
                        }
                        Ok(None) => {}
                        Err(_) => return,
                    }
                }
                let _ = stream.close();
            }));
            meters.push(Meter {
                input: input.index,
                app: app_name(input),
                peak,
            });
        }
        if meters.is_empty() {
            println!("No stream could be metered.");
            return Ok(());
        }

        let start = Instant::now();
        while start.elapsed() < RUN_FOR {
            thread::sleep(PRINT_EVERY);
            for m in &meters {
                let peak = m.peak.swap(0, Ordering::Relaxed);
                println!("input {} {}: peak {}%", m.input, m.app, peak * 100 / 32768);
            }
        }
        stop.store(true, Ordering::Relaxed);
        for r in readers {
            let _ = r.join();
        }
        Ok(())
    }

    fn app_name(i: &SinkInputInfo) -> String {
        i.properties
            .application_name()
            .unwrap_or(&i.name)
            .to_owned()
    }

    fn chunk_peak(chunk: &[u8]) -> u32 {
        chunk
            .as_chunks::<2>()
            .0
            .iter()
            .map(|s| u32::from(i16::from_le_bytes(*s).unsigned_abs()))
            .max()
            .unwrap_or(0)
    }
}
