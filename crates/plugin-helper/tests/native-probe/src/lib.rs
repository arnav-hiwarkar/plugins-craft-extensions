use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use craft_plugin::prelude::*;

struct Invert;

impl Effect for Invert {
    fn spec(&self) -> EffectSpec {
        EffectSpec::new("invert", "Invert", "Probe")
    }

    fn render(&self, _: &Cx, frame: &mut Frame) -> Result<()> {
        let amount = host::read_file(Root::Bundle, "amount")?;
        let [amount] = amount.as_slice() else { return Err("expected one amount byte".into()) };
        let amount = f32::from(*amount) / 4.0;
        frame.map(|[r, g, b, a]| [amount - r, amount - g, amount - b, a]);
        host::cache_put("probe-rendered", b"rendered")
    }
}

struct Announce;

impl Effect for Announce {
    fn spec(&self) -> EffectSpec {
        EffectSpec::new("announce", "Announce", "Probe")
    }

    fn render(&self, _: &Cx, frame: &mut Frame) -> Result<()> {
        host::notify("rendering");
        frame.map(|[r, g, b, a]| [1.0 - r, 1.0 - g, 1.0 - b, a]);
        Ok(())
    }
}

fn make() -> Plugin {
    Plugin::new()
        .effect(Invert)
        .effect(Announce)
        .command("hold", "Hold", || {
            host::notify("hold");
            Ok(())
        })
        .command("pid", "Process ID", || host::write_file(Root::Data, "pid", std::process::id().to_string().as_bytes()))
        .command("hang", "Hang", || {
            loop {
                std::hint::spin_loop();
            }
        })
        .command("crash", "Crash", || std::process::abort())
        .command("meet", "Meet", || {
            static INSIDE: AtomicUsize = AtomicUsize::new(0);
            INSIDE.fetch_add(1, Ordering::SeqCst);
            let started = Instant::now();
            while INSIDE.load(Ordering::SeqCst) < 2 {
                if started.elapsed() > Duration::from_secs(1) {
                    return Err("the calls ran one at a time".into());
                }
                std::thread::yield_now();
            }
            Ok(())
        })
        .command("sandbox", "Sandbox", || {
            let target = std::fs::read_to_string("target").map_err(|e| e.to_string())?;
            let port = std::fs::read_to_string("port").map_err(|e| e.to_string())?.parse::<u16>().map_err(|e| e.to_string())?;
            let results = [
                std::fs::read_to_string(&target).is_ok(),
                std::fs::write(&target, b"tampered").is_ok(),
                TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).is_ok(),
                TcpStream::connect((Ipv4Addr::LOCALHOST, port)).is_ok(),
                std::fs::write("inside", b"inside").is_ok(),
            ];
            host::write_file(Root::Data, "access", &results.map(u8::from))
        })
        .command("proxy", "Proxy", || {
            let target = std::fs::read_to_string("target").map_err(|e| e.to_string())?;
            host::write_file(Root::User, &target, b"tampered")
        })
}

#[cfg(not(feature = "serial"))]
craft_plugin::export!(make);
#[cfg(feature = "serial")]
craft_plugin::export!(make, serial);
