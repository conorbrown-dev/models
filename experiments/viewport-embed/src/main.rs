//! Can a native GPU viewport sit next to a web UI in one window?
//!
//! Layout, bottom to top:
//!   1. the window's own surface, drawn by wgpu with the real modeler renderer
//!   2. a transparent web view covering the window, whose HTML draws the
//!      panels and leaves a see-through hole where the 3D viewport should show
//!
//! A web view on top swallows every mouse event, even over the transparent
//! hole, so the page forwards mouse input to Rust as small text messages.
//! This is the same arrangement `wry` (the engine under Tauri) supports.
//!
//!     cargo run            (Linux: X11 only, see notes in docs/VIEWPORT_EMBEDDING.md)

use modeler_core::Vec3;
use modeler_render::{demo::demo_scene, DisplayMode, OrbitCamera, Renderer, ViewportSettings};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use winit::application::ApplicationHandler;
use winit::dpi::PhysicalSize;
use winit::event::WindowEvent;
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::window::{Window, WindowId};
use wry::dpi::{PhysicalPosition, PhysicalSize as WrySize};
use wry::{Rect, WebView, WebViewBuilder};

const HTML: &str = r#"<!doctype html><html><head><style>
  html, body { margin: 0; height: 100%; background: transparent; overflow: hidden;
               font: 13px system-ui, sans-serif; color: #d6d8df; }
  #app { display: flex; height: 100%; }
  #panel { width: 220px; box-sizing: border-box; padding: 12px; background: #25262d;
           border-right: 1px solid #111; }
  #panel h3 { margin: 0 0 8px; font-size: 12px; text-transform: uppercase; color: #8b8fa0; }
  #panel li { list-style: none; padding: 3px 6px; border-radius: 3px; }
  #panel li:hover { background: #33353f; }
  #panel ul { margin: 0 0 16px; padding: 0; }
  button { background: #33353f; color: inherit; border: 1px solid #44464f; border-radius: 3px;
           padding: 4px 8px; margin: 0 4px 4px 0; }
  /* Transparent on purpose: the native 3D viewport shows through here. */
  #hole { flex: 1; position: relative; background: transparent; }
  #tag { position: absolute; left: 8px; bottom: 8px; padding: 2px 6px; background: #000a;
         border-radius: 3px; font-size: 11px; }
</style></head><body><div id="app">
  <div id="panel"><h3>Outliner</h3>
    <ul><li>cube</li><li>sphere</li><li>cylinder</li><li>plane</li></ul>
    <h3>Display</h3>
    <button onclick="send('mode 0')">Solid</button><button onclick="send('mode 1')">Wire</button>
    <button onclick="send('mode 2')">Both</button></div>
  <div id="hole"><div id="tag">web UI over native wgpu viewport</div></div>
</div>
<script>
  const send = m => window.ipc.postMessage(m);
  const hole = document.getElementById('hole');
  let drag = null;
  hole.addEventListener('pointerdown', e => { drag = (e.shiftKey || e.button === 2) ? 'pan' : 'orbit'; hole.setPointerCapture(e.pointerId); });
  hole.addEventListener('pointerup', () => drag = null);
  hole.addEventListener('contextmenu', e => e.preventDefault());
  hole.addEventListener('pointermove', e => {
    if (!drag) return;
    const h = window.innerHeight;
    send(drag + ' ' + (e.movementX / h) + ' ' + (e.movementY / h));
  });
  hole.addEventListener('wheel', e => { e.preventDefault(); send('zoom ' + Math.pow(0.9, -e.deltaY / 100)); }, { passive: false });
</script></body></html>"#;

struct Gfx {
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    device: wgpu::Device,
    queue: wgpu::Queue,
    renderer: Renderer,
}

struct App {
    window: Option<Arc<Window>>,
    webview: Option<WebView>,
    gfx: Option<Gfx>,
    camera: OrbitCamera,
    settings: ViewportSettings,
    messages: Option<Receiver<String>>,
}

impl App {
    fn handle(&mut self, msg: &str) {
        if std::env::var_os("EMBED_LOG").is_some() {
            println!("ipc: {msg}");
        }
        let mut parts = msg.split_whitespace();
        let (Some(cmd), arg1, arg2) = (parts.next(), parts.next(), parts.next()) else {
            return;
        };
        let num = |s: Option<&str>| s.and_then(|v| v.parse::<f32>().ok()).unwrap_or(0.0);
        match cmd {
            "orbit" => self
                .camera
                .orbit(num(arg1) * std::f32::consts::PI, num(arg2) * std::f32::consts::PI),
            "pan" => self.camera.pan(num(arg1), num(arg2)),
            "zoom" => self.camera.zoom(num(arg1).max(0.01)),
            "mode" => {
                self.settings.mode = match num(arg1) as u32 {
                    0 => DisplayMode::Solid,
                    1 => DisplayMode::Wireframe,
                    _ => DisplayMode::SolidWithWireframe,
                }
            }
            _ => {}
        }
    }

    fn draw(&mut self) {
        let Some(gfx) = self.gfx.as_mut() else { return };
        use wgpu::CurrentSurfaceTexture as T;
        let frame = match gfx.surface.get_current_texture() {
            T::Success(f) | T::Suboptimal(f) => f,
            T::Outdated | T::Lost => {
                gfx.surface.configure(&gfx.device, &gfx.config);
                return;
            }
            _ => return,
        };
        let view = frame.texture.create_view(&Default::default());
        gfx.renderer.render(
            &view,
            (gfx.config.width, gfx.config.height),
            &self.camera,
            &self.settings,
        );
        gfx.queue.present(frame);
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.window.is_some() {
            return;
        }
        let mut attrs = Window::default_attributes()
            .with_title("viewport embed experiment")
            .with_inner_size(PhysicalSize::new(1100, 700));
        // Switches for isolating problems: EMBED_OPAQUE_WINDOW, EMBED_NO_WEBVIEW.
        attrs.transparent = std::env::var_os("EMBED_OPAQUE_WINDOW").is_none();
        #[cfg(windows)]
        {
            // Without this, Windows paints the window over its child web view.
            use winit::platform::windows::WindowAttributesExtWindows;
            attrs = attrs.with_clip_children(false);
        }
        let window = Arc::new(event_loop.create_window(attrs).expect("window"));

        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let surface = instance.create_surface(window.clone()).expect("surface");
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            compatible_surface: Some(&surface),
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .expect("adapter");
        println!("adapter: {}", adapter.get_info().name);
        let (device, queue) =
            pollster::block_on(adapter.request_device(&Default::default())).expect("device");
        let size = window.inner_size();
        let mut config = surface
            .get_default_config(&adapter, size.width.max(1), size.height.max(1))
            .expect("config");
        if let Some(f) = surface
            .get_capabilities(&adapter)
            .formats
            .iter()
            .find(|f| f.add_srgb_suffix() == **f)
        {
            config.format = *f;
        }
        surface.configure(&device, &config);
        let mut renderer = Renderer::new(device.clone(), queue.clone(), config.format);
        renderer.set_scene(&demo_scene());

        let (tx, rx) = channel::<String>();
        let webview = (std::env::var_os("EMBED_NO_WEBVIEW").is_none()).then(|| WebViewBuilder::new()
            .with_bounds(Rect {
                position: PhysicalPosition::new(0, 0).into(),
                size: WrySize::new(size.width, size.height).into(),
            })
            .with_transparent(true)
            .with_html(HTML)
            .with_ipc_handler(move |req| {
                let _ = tx.send(req.body().to_string());
            })
            .build_as_child(&window)
            .expect("web view"));

        self.messages = Some(rx);
        self.gfx = Some(Gfx {
            surface,
            config,
            device,
            queue,
            renderer,
        });
        self.webview = webview;
        window.request_redraw();
        self.window = Some(window);
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        match event {
            WindowEvent::CloseRequested => event_loop.exit(),
            WindowEvent::Resized(size) => {
                if let Some(g) = self.gfx.as_mut() {
                    g.config.width = size.width.max(1);
                    g.config.height = size.height.max(1);
                    g.surface.configure(&g.device, &g.config);
                }
                if let Some(wv) = &self.webview {
                    // On Linux/X11 the web view does not follow the window by itself.
                    let _ = wv.set_bounds(Rect {
                        position: PhysicalPosition::new(0, 0).into(),
                        size: WrySize::new(size.width, size.height).into(),
                    });
                }
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
            }
            WindowEvent::RedrawRequested => self.draw(),
            _ => {}
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        #[cfg(target_os = "linux")]
        while gtk::events_pending() {
            gtk::main_iteration_do(false);
        }
        let mut changed = false;
        let pending: Vec<String> = self
            .messages
            .as_ref()
            .map(|rx| rx.try_iter().collect())
            .unwrap_or_default();
        for msg in pending {
            self.handle(&msg);
            changed = true;
        }
        if changed {
            if let Some(w) = &self.window {
                w.request_redraw();
            }
        }
        // Poll gently: web view events arrive outside winit's own queue.
        event_loop.set_control_flow(ControlFlow::wait_duration(std::time::Duration::from_millis(8)));
    }
}

fn main() {
    #[cfg(target_os = "linux")]
    {
        use gtk::prelude::DisplayExtManual;
        gtk::init().expect("gtk");
        if gtk::gdk::Display::default().unwrap().backend().is_wayland() {
            eprintln!("Wayland session: this technique needs X11. Run with GDK_BACKEND=x11 WINIT_UNIX_BACKEND=x11.");
            std::process::exit(2);
        }
        winit::platform::x11::register_xlib_error_hook(Box::new(|_display, error| {
            let error = error as *mut x11_dl::xlib::XErrorEvent;
            (unsafe { (*error).error_code }) == 170
        }));
    }
    let mut camera = OrbitCamera::default();
    camera.frame_bounds(Vec3::new(-4.6, 0.0, -1.0), Vec3::new(4.6, 1.8, 1.0));
    let event_loop = EventLoop::new().expect("event loop");
    let mut app = App {
        window: None,
        webview: None,
        gfx: None,
        camera,
        settings: ViewportSettings::default(),
        messages: None,
    };
    event_loop.run_app(&mut app).expect("run");
}
