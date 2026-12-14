//! Virtual display + input injection through KWin's private Wayland protocols.
//!
//! KWin creates a real output (visible in System Settings → Display) and
//! publishes its frames as a PipeWire stream. No kernel module, no driver.
//!
//! KWin only exposes these protocols to executables that have a `.desktop`
//! file whose `Exec` points at them and that lists the interfaces in
//! `X-KDE-Wayland-Interfaces` (see `install_desktop_authorization`).

mod protocols;
pub mod capture;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Context, Result};
use tracing::{debug, info, warn};
use wayland_client::protocol::{wl_output, wl_registry};
use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle, WEnum};
use wayland_protocols::xdg::xdg_output::zv1::client::{zxdg_output_manager_v1, zxdg_output_v1};

use protocols::fake_input::org_kde_kwin_fake_input::OrgKdeKwinFakeInput;
use protocols::screencast::zkde_screencast_stream_unstable_v1::{
    self as stream_proto, ZkdeScreencastStreamUnstableV1,
};
use protocols::screencast::zkde_screencast_unstable_v1::ZkdeScreencastUnstableV1;

pub const SCREENCAST_IFACE: &str = "zkde_screencast_unstable_v1";
pub const FAKE_INPUT_IFACE: &str = "org_kde_kwin_fake_input";

/// Position and size of an output in KWin's global logical coordinate space.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Geometry {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Debug, Clone, Default)]
struct OutputInfo {
    name: Option<String>,
    description: Option<String>,
    x: i32,
    y: i32,
    mode_w: i32,
    mode_h: i32,
    scale: i32,
    done: bool,
    /// xdg-output logical position and size (preferred when present).
    logical: Option<(i32, i32, i32, i32)>,
}

#[derive(Debug, Clone)]
enum StreamState {
    Pending,
    Ready { node: u32 },
    Failed(String),
    Closed,
}

struct StreamSlot {
    state: Mutex<(StreamState, Option<u64>)>,
    cv: Condvar,
}

impl StreamSlot {
    fn set(&self, s: StreamState) {
        let mut g = self.state.lock().unwrap();
        g.0 = s;
        self.cv.notify_all();
    }
}

#[derive(Default)]
struct Shared {
    outputs: HashMap<u32, OutputInfo>,
    dead: bool,
}

struct State {
    shared: Arc<Mutex<Shared>>,
    globals: Vec<(u32, String, u32)>,
    xdg: Option<zxdg_output_manager_v1::ZxdgOutputManagerV1>,
    wl_outputs: HashMap<u32, wl_output::WlOutput>,
}

/// Connection to the running KWin compositor.
pub struct Compositor {
    conn: Connection,
    qh: QueueHandle<State>,
    screencast: ZkdeScreencastUnstableV1,
    fake_input: Option<OrgKdeKwinFakeInput>,
    shared: Arc<Mutex<Shared>>,
}

impl Compositor {
    /// Connects to `$WAYLAND_DISPLAY` and binds the KWin protocols.
    pub fn connect() -> Result<Arc<Self>> {
        let conn = Connection::connect_to_env().context(
            "não foi possível conectar ao compositor Wayland (a sessão é Wayland/KDE Plasma?)",
        )?;
        let mut queue: EventQueue<State> = conn.new_event_queue();
        let qh = queue.handle();
        let shared = Arc::new(Mutex::new(Shared::default()));
        let mut state = State { shared: shared.clone(), globals: Vec::new(), xdg: None, wl_outputs: HashMap::new() };

        let registry = conn.display().get_registry(&qh, ());
        queue.roundtrip(&mut state)?;

        if let Some(&(n, _, v)) = state.globals.iter().find(|g| g.1 == "zxdg_output_manager_v1") {
            let mgr: zxdg_output_manager_v1::ZxdgOutputManagerV1 = registry.bind(n, v.min(3), &qh, ());
            for (gname, o) in &state.wl_outputs {
                mgr.get_xdg_output(o, &qh, *gname);
            }
            state.xdg = Some(mgr);
        }
        let find = |iface: &str| state.globals.iter().find(|g| g.1 == iface).map(|g| (g.0, g.2));
        let (sc_name, sc_ver) = find(SCREENCAST_IFACE).ok_or_else(|| {
            anyhow!(
                "KWin não liberou {SCREENCAST_IFACE} para este programa. \
                 Rode `padwing --install` (cria o arquivo .desktop de autorização) e tente de novo."
            )
        })?;
        if sc_ver < 2 {
            bail!("KWin muito antigo: {SCREENCAST_IFACE} v{sc_ver} (precisa v2+)");
        }
        let screencast: ZkdeScreencastUnstableV1 =
            registry.bind(sc_name, sc_ver.min(6), &qh, ());
        let fake_input = find(FAKE_INPUT_IFACE).map(|(n, v)| {
            let fi: OrgKdeKwinFakeInput = registry.bind(n, v.min(6), &qh, ());
            fi.authenticate("Padwing".into(), "Toque no tablet usado como segundo monitor".into());
            fi
        });
        if fake_input.is_none() {
            warn!("{FAKE_INPUT_IFACE} indisponível: toque do tablet desativado");
        }
        queue.roundtrip(&mut state)?;
        info!(screencast_version = sc_ver, input = fake_input.is_some(), "KWin conectado");

        let thread_shared = shared.clone();
        std::thread::Builder::new()
            .name("padwing-wayland".into())
            .spawn(move || {
                loop {
                    if let Err(e) = queue.blocking_dispatch(&mut state) {
                        warn!("conexão Wayland encerrada: {e}");
                        thread_shared.lock().unwrap().dead = true;
                        break;
                    }
                }
            })?;

        Ok(Arc::new(Self { conn, qh, screencast, fake_input, shared }))
    }

    pub fn has_input(&self) -> bool {
        self.fake_input.is_some()
    }

    pub fn is_alive(&self) -> bool {
        !self.shared.lock().unwrap().dead
    }

    /// Creates a virtual output of `width`x`height` *physical* pixels.
    /// `scale` is the output scale (logical size = physical / scale).
    pub fn create_virtual_output(
        self: &Arc<Self>,
        name: &str,
        description: &str,
        width: u32,
        height: u32,
        scale: f64,
    ) -> Result<VirtualOutput> {
        let scale = scale.clamp(1.0, 4.0);
        // KWin (6.x) uses width x height as the output's pixel mode; the scale
        // only sets the logical size. KWin may replace the scale with the one
        // it saved for this output name: callers check `geometry()`.
        let (pw, ph) = (width as i32, height as i32);
        let lw = (width as f64 / scale).round() as i32;
        let lh = (height as f64 / scale).round() as i32;
        let slot = Arc::new(StreamSlot {
            state: Mutex::new((StreamState::Pending, None)),
            cv: Condvar::new(),
        });
        let embedded = 2u32; // pointer = embedded
        let stream = if self.screencast.version() >= 4 {
            self.screencast.stream_virtual_output_with_description(
                name.into(),
                description.into(),
                pw,
                ph,
                scale,
                embedded,
                &self.qh,
                slot.clone(),
            )
        } else {
            self.screencast.stream_virtual_output(name.into(), pw, ph, scale, embedded, &self.qh, slot.clone())
        };
        self.conn.flush()?;

        let deadline = Instant::now() + Duration::from_secs(5);
        let mut g = slot.state.lock().unwrap();
        loop {
            match &g.0 {
                StreamState::Ready { node } => {
                    let node = *node;
                    let serial = g.1;
                    drop(g);
                    info!(node, ?serial, width, height, scale, "saída virtual criada");
                    return Ok(VirtualOutput {
                        comp: self.clone(),
                        stream: Some(stream),
                        slot,
                        node_id: node,
                        serial,
                        name: name.to_string(),
                        logical: (lw, lh),
                    });
                }
                StreamState::Failed(e) => {
                    let e = e.clone();
                    drop(g);
                    stream.close();
                    let _ = self.conn.flush();
                    bail!("KWin recusou criar a tela virtual: {e}");
                }
                StreamState::Closed => bail!("KWin encerrou a tela virtual imediatamente"),
                StreamState::Pending => {}
            }
            let now = Instant::now();
            if now >= deadline {
                bail!("KWin não respondeu ao pedido de tela virtual em 5 s");
            }
            g = slot.cv.wait_timeout(g, deadline - now).unwrap().0;
        }
    }

    fn output_geometry(&self, name: &str, logical: (i32, i32)) -> Option<Geometry> {
        let sh = self.shared.lock().unwrap();
        sh.outputs
            .values()
            .find(|o| {
                let virt = format!("Virtual-{name}");
                o.done && o.name.as_deref().is_some_and(|n| n == name || n == virt)
            })
            .map(|o| match o.logical {
                Some((x, y, w, h)) if w > 0 && h > 0 => Geometry { x, y, width: w, height: h },
                _ => Geometry { x: o.x, y: o.y, width: logical.0, height: logical.1 },
            })
    }

    /// All outputs with their logical geometry.
    pub fn outputs(&self) -> Vec<(String, Geometry)> {
        let sh = self.shared.lock().unwrap();
        sh.outputs
            .values()
            .filter(|o| o.done)
            .filter_map(|o| {
                let name = o.name.clone()?;
                let g = match o.logical {
                    Some((x, y, w, h)) if w > 0 => Geometry { x, y, width: w, height: h },
                    _ => {
                        let sc = o.scale.max(1);
                        Geometry { x: o.x, y: o.y, width: o.mode_w / sc, height: o.mode_h / sc }
                    }
                };
                Some((name, g))
            })
            .collect()
    }

    /// Debug helper: all outputs KWin announced.
    pub fn describe_outputs(&self) -> Vec<String> {
        let sh = self.shared.lock().unwrap();
        sh.outputs
            .values()
            .map(|o| {
                format!(
                    "{:?} ({:?}) pos {}x{} mode {}x{} scale {}",
                    o.name, o.description, o.x, o.y, o.mode_w, o.mode_h, o.scale
                )
            })
            .collect()
    }

    // ---- input (global logical coordinates) ----

    pub fn touch_down(&self, id: u32, x: f64, y: f64) {
        if let Some(fi) = &self.fake_input {
            fi.touch_down(id, x, y);
        }
    }
    pub fn touch_motion(&self, id: u32, x: f64, y: f64) {
        if let Some(fi) = &self.fake_input {
            fi.touch_motion(id, x, y);
        }
    }
    pub fn touch_up(&self, id: u32) {
        if let Some(fi) = &self.fake_input {
            fi.touch_up(id);
        }
    }
    pub fn touch_cancel(&self) {
        if let Some(fi) = &self.fake_input {
            fi.touch_cancel();
        }
    }
    /// Ends a batch of touch events and sends them to the compositor.
    pub fn touch_frame(&self) {
        if let Some(fi) = &self.fake_input {
            fi.touch_frame();
            let _ = self.conn.flush();
        }
    }
    pub fn pointer_absolute(&self, x: f64, y: f64) {
        if let Some(fi) = &self.fake_input {
            if fi.version() >= 3 {
                fi.pointer_motion_absolute(x, y);
            }
        }
    }
    /// Linux evdev button code (BTN_LEFT = 0x110), pressed = true/false.
    pub fn pointer_button(&self, button: u32, pressed: bool) {
        if let Some(fi) = &self.fake_input {
            fi.button(button, pressed as u32);
        }
    }
    /// axis 0 = vertical, 1 = horizontal; value in logical pixels.
    pub fn pointer_axis(&self, axis: u32, value: f64) {
        if let Some(fi) = &self.fake_input {
            fi.axis(axis, value);
        }
    }
    pub fn flush(&self) {
        let _ = self.conn.flush();
    }
}

/// A KWin virtual output. Destroyed (removed from the desktop) on drop.
pub struct VirtualOutput {
    comp: Arc<Compositor>,
    stream: Option<ZkdeScreencastStreamUnstableV1>,
    slot: Arc<StreamSlot>,
    /// PipeWire node id of the stream.
    pub node_id: u32,
    /// PipeWire object serial (protocol v6+), preferred over `node_id`.
    pub serial: Option<u64>,
    name: String,
    logical: (i32, i32),
}

impl VirtualOutput {
    /// Current global logical geometry (changes when the user moves it).
    pub fn geometry(&self) -> Option<Geometry> {
        self.comp.output_geometry(&self.name, self.logical)
    }

    pub fn wait_geometry(&self, timeout: Duration) -> Option<Geometry> {
        let end = Instant::now() + timeout;
        loop {
            if let Some(g) = self.geometry() {
                return Some(g);
            }
            if Instant::now() >= end {
                return None;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    pub fn is_closed(&self) -> bool {
        matches!(self.slot.state.lock().unwrap().0, StreamState::Closed | StreamState::Failed(_))
            || !self.comp.is_alive()
    }

    /// Output name as KWin reports it (e.g. "Virtual-Padwing").
    pub fn output_name(&self) -> String {
        format!("Virtual-{}", self.name)
    }

    pub fn compositor(&self) -> &Arc<Compositor> {
        &self.comp
    }

    /// PipeWire target string (serial if known, else node id).
    pub fn pipewire_target(&self) -> String {
        match self.serial {
            Some(s) => s.to_string(),
            None => self.node_id.to_string(),
        }
    }
}

impl Drop for VirtualOutput {
    fn drop(&mut self) {
        if let Some(s) = self.stream.take() {
            s.close();
            self.comp.flush();
            info!("saída virtual removida");
        }
    }
}

// ---------------- dispatch ----------------

impl Dispatch<wl_registry::WlRegistry, ()> for State {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            wl_registry::Event::Global { name, interface, version } => {
                if interface == "wl_output" {
                    let o: wl_output::WlOutput = registry.bind(name, version.min(4), qh, name);
                    if let Some(mgr) = &state.xdg {
                        mgr.get_xdg_output(&o, qh, name);
                    }
                    state.wl_outputs.insert(name, o);
                    state.shared.lock().unwrap().outputs.insert(name, OutputInfo::default());
                }
                state.globals.push((name, interface, version));
            }
            wl_registry::Event::GlobalRemove { name } => {
                state.shared.lock().unwrap().outputs.remove(&name);
                if let Some(o) = state.wl_outputs.remove(&name) {
                    if o.version() >= 3 {
                        o.release();
                    }
                }
                state.globals.retain(|g| g.0 != name);
            }
            _ => {}
        }
    }
}

impl Dispatch<wl_output::WlOutput, u32> for State {
    fn event(
        state: &mut Self,
        _: &wl_output::WlOutput,
        event: wl_output::Event,
        gname: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let mut sh = state.shared.lock().unwrap();
        let o = sh.outputs.entry(*gname).or_default();
        match event {
            wl_output::Event::Geometry { x, y, .. } => {
                o.x = x;
                o.y = y;
            }
            wl_output::Event::Mode { flags, width, height, .. } => {
                if let WEnum::Value(f) = flags {
                    if f.contains(wl_output::Mode::Current) {
                        o.mode_w = width;
                        o.mode_h = height;
                    }
                }
            }
            wl_output::Event::Scale { factor } => o.scale = factor,
            wl_output::Event::Name { name } => o.name = Some(name),
            wl_output::Event::Description { description } => o.description = Some(description),
            wl_output::Event::Done => {
                o.done = true;
                debug!(?o, "output atualizado");
            }
            _ => {}
        }
    }
}

impl Dispatch<ZkdeScreencastStreamUnstableV1, Arc<StreamSlot>> for State {
    fn event(
        _: &mut Self,
        _: &ZkdeScreencastStreamUnstableV1,
        event: stream_proto::Event,
        slot: &Arc<StreamSlot>,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            stream_proto::Event::Serial { object_serial_hi, object_serial_low } => {
                slot.state.lock().unwrap().1 =
                    Some(((object_serial_hi as u64) << 32) | object_serial_low as u64);
            }
            stream_proto::Event::Created { node } => slot.set(StreamState::Ready { node }),
            stream_proto::Event::Failed { error } => slot.set(StreamState::Failed(error)),
            stream_proto::Event::Closed => slot.set(StreamState::Closed),
        }
    }
}

impl Dispatch<zxdg_output_v1::ZxdgOutputV1, u32> for State {
    fn event(
        state: &mut Self,
        _: &zxdg_output_v1::ZxdgOutputV1,
        event: zxdg_output_v1::Event,
        gname: &u32,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let mut sh = state.shared.lock().unwrap();
        let o = sh.outputs.entry(*gname).or_default();
        let l = o.logical.get_or_insert((0, 0, 0, 0));
        match event {
            zxdg_output_v1::Event::LogicalPosition { x, y } => {
                l.0 = x;
                l.1 = y;
            }
            zxdg_output_v1::Event::LogicalSize { width, height } => {
                l.2 = width;
                l.3 = height;
            }
            zxdg_output_v1::Event::Name { name } => {
                o.name.get_or_insert(name);
            }
            _ => {}
        }
    }
}

wayland_client::delegate_noop!(State: ignore zxdg_output_manager_v1::ZxdgOutputManagerV1);
wayland_client::delegate_noop!(State: ignore ZkdeScreencastUnstableV1);
wayland_client::delegate_noop!(State: ignore OrgKdeKwinFakeInput);

// ---------------- authorization ----------------

/// Path of the `.desktop` file that authorizes `exe` with KWin.
pub fn desktop_file_path() -> PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share"));
    base.join("applications/br.com.padwing.desktop")
}

/// Writes the `.desktop` file KWin uses to grant the private protocols to
/// `exe`, then refreshes the KDE service cache. Returns true if it changed.
pub fn install_desktop_authorization(exe: &Path) -> Result<bool> {
    let exe = exe.canonicalize().context("caminho do executável")?;
    let content = format!(
        "[Desktop Entry]\n\
         Type=Application\n\
         Name=Padwing\n\
         GenericName=Second monitor\n\
         GenericName[pt_BR]=Segundo monitor\n\
         Comment=Use an Android tablet as a second monitor over Wi-Fi\n\
         Comment[pt_BR]=Use o tablet Android como segundo monitor pelo Wi-Fi\n\
         Exec={} %U\n\
         Icon=br.com.padwing\n\
         Terminal=false\n\
         Categories=Utility;System;\n\
         Keywords=monitor;display;tablet;screen;tela;padwing;\n\
         StartupNotify=false\n\
         X-KDE-Wayland-Interfaces={},{}\n",
        exe.display(),
        SCREENCAST_IFACE,
        FAKE_INPUT_IFACE
    );
    let path = desktop_file_path();
    if std::fs::read_to_string(&path).ok().as_deref() == Some(content.as_str()) {
        return Ok(false);
    }
    std::fs::create_dir_all(path.parent().unwrap())?;
    std::fs::write(&path, content)?;
    // KWin reads the sycoca cache; rebuild it so the grant applies now.
    for tool in ["kbuildsycoca6", "kbuildsycoca5"] {
        if std::process::Command::new(tool)
            .arg("--noincremental")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
        {
            break;
        }
    }
    Ok(true)
}
