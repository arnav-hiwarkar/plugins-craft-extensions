use std::net::{Ipv4Addr, TcpListener, TcpStream};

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

fn make() -> Plugin {
    Plugin::new()
        .effect(Invert)
        .command("pid", "Process ID", |_| host::write_file(Root::Data, "pid", std::process::id().to_string().as_bytes()))
        .command("hang", "Hang", |_| -> Result<()> {
            loop {
                std::hint::spin_loop();
            }
        })
        .command("crash", "Crash", |_| -> Result<()> { std::process::abort() })
        .command("sandbox", "Sandbox", |_| {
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
        .command("proxy", "Proxy", |_| {
            let target = std::fs::read_to_string("target").map_err(|e| e.to_string())?;
            host::write_file(Root::User, &target, b"tampered")
        })
}

craft_plugin::export!(make);
