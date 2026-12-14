//! Needs write access to /dev/uinput: `cargo test -p padwing-input -- --ignored`.
use padwing_input::VirtualPad;

#[test]
#[ignore]
fn creates_and_removes_a_pad() {
    let name = format!("Padwing test pad {}", std::process::id());
    let mut p = VirtualPad::new(&name).expect("uinput");
    std::thread::sleep(std::time::Duration::from_millis(300));
    let devs = std::fs::read_to_string("/proc/bus/input/devices").unwrap();
    assert!(devs.contains(&name), "device not listed");
    assert!(devs.contains("Vendor=045e Product=028e"));
    p.update(1, [1000, -1000, 0, 0, 32767, 0]);
    drop(p);
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(!std::fs::read_to_string("/proc/bus/input/devices").unwrap().contains(&name));
}
