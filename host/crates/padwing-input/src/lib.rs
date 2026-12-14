//! Virtual game controllers through `/dev/uinput`.
//!
//! Each controller on the client (TV) becomes an Xbox 360 pad on the PC
//! (USB id 045e:028e, the layout games and SDL know best). The client sends
//! the W3C "standard" mapping; see [`VirtualPad::update`].

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::io::AsRawFd;

use anyhow::{bail, Context, Result};

const EV_SYN: u16 = 0x00;
const EV_KEY: u16 = 0x01;
const EV_ABS: u16 = 0x03;
const SYN_REPORT: u16 = 0;

const ABS_X: u16 = 0x00;
const ABS_Y: u16 = 0x01;
const ABS_Z: u16 = 0x02;
const ABS_RX: u16 = 0x03;
const ABS_RY: u16 = 0x04;
const ABS_RZ: u16 = 0x05;
const ABS_HAT0X: u16 = 0x10;
const ABS_HAT0Y: u16 = 0x11;

const BTN_A: u16 = 0x130;
const BTN_B: u16 = 0x131;
const BTN_X: u16 = 0x133;
const BTN_Y: u16 = 0x134;
const BTN_TL: u16 = 0x136;
const BTN_TR: u16 = 0x137;
const BTN_SELECT: u16 = 0x13a;
const BTN_START: u16 = 0x13b;
const BTN_MODE: u16 = 0x13c;
const BTN_THUMBL: u16 = 0x13d;
const BTN_THUMBR: u16 = 0x13e;

// ioctl numbers from <linux/uinput.h>.
const UI_SET_EVBIT: libc::c_ulong = 0x4004_5564;
const UI_SET_KEYBIT: libc::c_ulong = 0x4004_5565;
const UI_SET_ABSBIT: libc::c_ulong = 0x4004_5567;
const UI_DEV_CREATE: libc::c_ulong = 0x5501;
const UI_DEV_DESTROY: libc::c_ulong = 0x5502;

/// W3C standard-mapping button index → Linux key code (`None`: not a key).
const BUTTONS: [Option<u16>; 17] = [
    Some(BTN_A),      // 0 bottom
    Some(BTN_B),      // 1 right
    Some(BTN_X),      // 2 left
    Some(BTN_Y),      // 3 top
    Some(BTN_TL),     // 4 LB
    Some(BTN_TR),     // 5 RB
    None,             // 6 LT (analog axis)
    None,             // 7 RT (analog axis)
    Some(BTN_SELECT), // 8 back / view
    Some(BTN_START),  // 9 start / menu
    Some(BTN_THUMBL), // 10 left stick
    Some(BTN_THUMBR), // 11 right stick
    None,             // 12-15 d-pad (hat axes)
    None,
    None,
    None,
    Some(BTN_MODE), // 16 guide
];

#[repr(C)]
struct InputId {
    bustype: u16,
    vendor: u16,
    product: u16,
    version: u16,
}

/// Legacy `struct uinput_user_dev` (supported by every kernel).
#[repr(C)]
struct UinputUserDev {
    name: [u8; 80],
    id: InputId,
    ff_effects_max: u32,
    absmax: [i32; 64],
    absmin: [i32; 64],
    absfuzz: [i32; 64],
    absflat: [i32; 64],
}

#[repr(C)]
struct InputEvent {
    time: libc::timeval,
    kind: u16,
    code: u16,
    value: i32,
}

/// One virtual controller. Removed from the system when dropped.
pub struct VirtualPad {
    file: File,
    buttons: u32,
    axes: [i32; 8],
}

impl VirtualPad {
    /// True if this user may create virtual devices.
    pub fn available() -> bool {
        OpenOptions::new().write(true).open("/dev/uinput").is_ok()
    }

    pub fn new(name: &str) -> Result<Self> {
        let file = OpenOptions::new()
            .write(true)
            .custom_flags(libc::O_NONBLOCK)
            .open("/dev/uinput")
            .context("sem permissão para /dev/uinput")?;
        let fd = file.as_raw_fd();
        let set = |req: libc::c_ulong, v: u16| -> Result<()> {
            if unsafe { libc::ioctl(fd, req, v as libc::c_int) } < 0 {
                bail!("ioctl uinput: {}", std::io::Error::last_os_error());
            }
            Ok(())
        };
        set(UI_SET_EVBIT, EV_KEY)?;
        set(UI_SET_EVBIT, EV_ABS)?;
        set(UI_SET_EVBIT, EV_SYN)?;
        for k in BUTTONS.iter().flatten() {
            set(UI_SET_KEYBIT, *k)?;
        }
        let mut dev = UinputUserDev {
            name: [0; 80],
            id: InputId { bustype: 0x03, vendor: 0x045e, product: 0x028e, version: 0x0110 },
            ff_effects_max: 0,
            absmax: [0; 64],
            absmin: [0; 64],
            absfuzz: [0; 64],
            absflat: [0; 64],
        };
        let n = name.len().min(79);
        dev.name[..n].copy_from_slice(&name.as_bytes()[..n]);
        for a in [ABS_X, ABS_Y, ABS_RX, ABS_RY] {
            set(UI_SET_ABSBIT, a)?;
            dev.absmin[a as usize] = -32768;
            dev.absmax[a as usize] = 32767;
            dev.absfuzz[a as usize] = 16;
            dev.absflat[a as usize] = 128;
        }
        for a in [ABS_Z, ABS_RZ] {
            set(UI_SET_ABSBIT, a)?;
            dev.absmax[a as usize] = 255;
        }
        for a in [ABS_HAT0X, ABS_HAT0Y] {
            set(UI_SET_ABSBIT, a)?;
            dev.absmin[a as usize] = -1;
            dev.absmax[a as usize] = 1;
        }
        let bytes = unsafe {
            std::slice::from_raw_parts(&dev as *const _ as *const u8, std::mem::size_of::<UinputUserDev>())
        };
        (&file).write_all(bytes).context("uinput: escrever descrição")?;
        if unsafe { libc::ioctl(fd, UI_DEV_CREATE) } < 0 {
            bail!("uinput: criar dispositivo: {}", std::io::Error::last_os_error());
        }
        Ok(Self { file, buttons: 0, axes: [0; 8] })
    }

    fn emit(&mut self, kind: u16, code: u16, value: i32) {
        let mut tv = libc::timeval { tv_sec: 0, tv_usec: 0 };
        unsafe { libc::gettimeofday(&mut tv, std::ptr::null_mut()) };
        let ev = InputEvent { time: tv, kind, code, value };
        let bytes =
            unsafe { std::slice::from_raw_parts(&ev as *const _ as *const u8, std::mem::size_of::<InputEvent>()) };
        let _ = (&self.file).write_all(bytes);
    }

    /// Applies a full controller state and emits only what changed.
    /// `buttons`: W3C standard bits (0..=16). `axes`: left x, left y,
    /// right x, right y (−32767..32767, y down), left and right trigger
    /// (0..32767).
    pub fn update(&mut self, buttons: u32, axes: [i16; 6]) {
        let changed = buttons ^ self.buttons;
        for (i, code) in BUTTONS.iter().enumerate() {
            if let Some(code) = code {
                if changed & (1 << i) != 0 {
                    self.emit(EV_KEY, *code, ((buttons >> i) & 1) as i32);
                }
            }
        }
        let bit = |i: u32| (buttons >> i) & 1 == 1;
        let hat_x = if bit(14) { -1 } else if bit(15) { 1 } else { 0 };
        let hat_y = if bit(12) { -1 } else if bit(13) { 1 } else { 0 };
        let trig = |v: i16| (v.max(0) as i32 * 255 + 16383) / 32767;
        let new = [
            axes[0] as i32,
            axes[1] as i32,
            axes[2] as i32,
            axes[3] as i32,
            trig(axes[4]),
            trig(axes[5]),
            hat_x,
            hat_y,
        ];
        let codes = [ABS_X, ABS_Y, ABS_RX, ABS_RY, ABS_Z, ABS_RZ, ABS_HAT0X, ABS_HAT0Y];
        for i in 0..8 {
            if new[i] != self.axes[i] {
                self.emit(EV_ABS, codes[i], new[i]);
            }
        }
        self.buttons = buttons;
        self.axes = new;
        self.emit(EV_SYN, SYN_REPORT, 0);
    }
}

impl Drop for VirtualPad {
    fn drop(&mut self) {
        // Release everything first so a game never sees a stuck button.
        self.update(0, [0; 6]);
        unsafe { libc::ioctl(self.file.as_raw_fd(), UI_DEV_DESTROY) };
    }
}
