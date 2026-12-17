#[cfg(target_os = "windows")]
mod cli {
    #[path = "../common.rs"]
    mod common;

    use anyhow::{Result, anyhow};
    use clap::Parser;
    use common::ExampleDevice;
    use rockusb::windows::{Devices, RockusbDevice as Device};

    fn list_available_devices() -> Result<()> {
        let devices = Devices::new()?;
        println!("Available rockchip devices (Rockusb driver)");
        for d in devices.iter() {
            println!(
                "* {:04x}:{:04x} - {}",
                d.vid,
                d.pid,
                d.interface_path.to_string_lossy()
            );
        }
        if devices.iter().count() == 0 {
            println!(
                "(none; check the Rockusb driver is installed and the board is in maskrom/loader mode)"
            );
        }
        Ok(())
    }

    pub fn main() -> Result<()> {
        #[derive(Debug, Parser)]
        struct WindowsOpts {
            #[arg(short, long)]
            /// Device to use, specified as <vid>:<pid> (e.g. 2207:350a)
            device: Option<String>,
            #[command(subcommand)]
            command: common::Command,
        }
        let opt = WindowsOpts::parse();

        // Commands that don't talk a device
        if matches!(opt.command, common::Command::List) {
            return list_available_devices();
        }

        let devices = Devices::new()?;
        let selection = opt.device.as_deref().map(|s| s.to_lowercase());
        let candidates: Vec<_> = devices
            .iter()
            .filter(|d| match &selection {
                Some(sel) => format!("{:04x}:{:04x}", d.vid, d.pid) == *sel,
                None => true,
            })
            .cloned()
            .collect();
        let info = match candidates.len() {
            0 => {
                let _ = list_available_devices();
                return Err(anyhow!("Specified device not found"));
            }
            1 => candidates[0].clone(),
            _ => {
                let _ = list_available_devices();
                return Err(anyhow!("Please select a specific device using the -d option"));
            }
        };

        let device = Device::from_interface_path(std::path::Path::new(&info.interface_path))
            .map_err(|e| anyhow!("Failed to open {:04x}:{:04x}: {}", info.vid, info.pid, e))?;

        let device = ExampleDevice::new(device);

        opt.command.run(device)
    }
}

#[cfg(target_os = "windows")]
fn main() -> anyhow::Result<()> {
    cli::main()
}

#[cfg(not(target_os = "windows"))]
fn main() {
    eprintln!("rockusb-windows requires Windows (official Rockusb driver transport)");
    std::process::exit(1);
}
