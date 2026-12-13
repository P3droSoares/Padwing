use std::time::Duration;
fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt().with_env_filter("debug").init();
    let exe = std::env::current_exe()?;
    println!("auth changed: {}", padwing_display::install_desktop_authorization(&exe)?);
    let comp = padwing_display::Compositor::connect()?;
    println!("before: {:#?}", comp.describe_outputs());
    let vo = comp.create_virtual_output("Padwing", "Padwing tablet", 1280, 800, 1.0)?;
    println!("node {} serial {:?}", vo.node_id, vo.serial);
    std::thread::sleep(Duration::from_secs(1));
    println!("after: {:#?}", comp.describe_outputs());
    println!("geometry: {:?}", vo.wait_geometry(Duration::from_secs(2)));
    std::thread::sleep(Duration::from_secs(3));
    drop(vo);
    std::thread::sleep(Duration::from_millis(500));
    Ok(())
}
