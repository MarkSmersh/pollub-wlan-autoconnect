use anyhow::Result;
use tray_icon::{
    menu::{Menu, MenuEvent, MenuId, MenuItem},
    Icon, TrayIcon, TrayIconBuilder,
};

fn build() -> Result<(TrayIcon, MenuId, MenuId)> {
    let menu = Menu::new();
    let open = MenuItem::new("Open POLLUB WLAN", true, None);
    let quit = MenuItem::new("Quit POLLUB WLAN", true, None);
    menu.append(&open)?;
    menu.append(&quit)?;

    // Draw a small Wi-Fi glyph for the native tray or menu bar.
    let mut rgba = Vec::new();
    for y in 0_i16..24 {
        for x in 0_i16..24 {
            let dx = f32::from(x) - 11.5;
            let dy = f32::from(y) - 18.0;
            let radius = dx.hypot(dy);
            let visible = radius < 2.0
                || (dy < -dx.abs() * 0.9
                    && [5.0_f32, 9.0, 13.0]
                        .iter()
                        .any(|ring| (radius - ring).abs() <= 1.15));
            rgba.extend_from_slice(&[42, 133, 211, if visible { 255 } else { 0 }]);
        }
    }

    let tray = TrayIconBuilder::new()
        .with_tooltip("POLLUB WLAN")
        .with_menu(Box::new(menu))
        .with_icon(Icon::from_rgba(rgba, 24, 24)?)
        .build()?;
    Ok((tray, open.id().clone(), quit.id().clone()))
}

#[cfg(target_os = "linux")]
pub fn run(ready: impl FnOnce(), finished: impl Fn() -> bool, mut reopen: impl FnMut()) -> Result<()> {
    use std::time::Duration;

    let (_tray, open, quit) = build()?;
    ready();
    while !finished() {
        if let Ok(event) = MenuEvent::receiver().recv_timeout(Duration::from_millis(500)) {
            if event.id == quit {
                break;
            }
            if event.id == open {
                reopen();
            }
        }
    }
    Ok(())
}

#[cfg(any(target_os = "macos", target_os = "windows"))]
pub fn run(ready: impl FnOnce(), finished: impl Fn() -> bool, reopen: impl FnMut()) -> Result<()> {
    use std::{sync::Arc, time::{Duration, Instant}};
    use winit::{
        application::ApplicationHandler,
        event::{StartCause, WindowEvent},
        event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
        window::WindowId,
    };

    struct App<R, F, O> {
        ready: Option<R>,
        finished: F,
        reopen: O,
        tray: Option<(TrayIcon, MenuId, MenuId)>,
        error: Option<anyhow::Error>,
    }

    impl<R: FnOnce(), F: Fn() -> bool, O: FnMut()> ApplicationHandler<MenuEvent> for App<R, F, O> {
        fn new_events(&mut self, event_loop: &ActiveEventLoop, cause: StartCause) {
            if cause == StartCause::Init {
                match build() {
                    Ok(tray) => {
                        self.tray = Some(tray);
                        if let Some(ready) = self.ready.take() {
                            ready();
                        }
                    }
                    Err(error) => {
                        self.error = Some(error);
                        event_loop.exit();
                    }
                }
            }
        }

        fn resumed(&mut self, _: &ActiveEventLoop) {}

        fn window_event(&mut self, _: &ActiveEventLoop, _: WindowId, _: WindowEvent) {}

        fn user_event(&mut self, event_loop: &ActiveEventLoop, event: MenuEvent) {
            if let Some((_, open, quit)) = &self.tray {
                if &event.id == quit {
                    event_loop.exit();
                } else if &event.id == open {
                    (self.reopen)();
                }
            }
        }

        fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
            if (self.finished)() {
                event_loop.exit();
            }
            event_loop.set_control_flow(ControlFlow::WaitUntil(
                Instant::now() + Duration::from_millis(500),
            ));
        }
    }

    let builder = EventLoop::<MenuEvent>::with_user_event();
    #[cfg(target_os = "macos")]
    let builder = {
        let mut builder = builder;
        use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
        builder.with_activation_policy(ActivationPolicy::Accessory);
        builder.with_activate_ignoring_other_apps(false);
        builder
    };
    let event_loop = { builder }.build()?;
    let proxy = event_loop.create_proxy();
    let previous_handler = MenuEvent::set_event_handler(Some(Arc::new(move |event| {
        let _ = proxy.send_event(event);
    })));
    let mut app = App {
        ready: Some(ready),
        finished,
        reopen,
        tray: None,
        error: None,
    };
    let result = event_loop.run_app(&mut app);
    MenuEvent::set_event_handler(previous_handler);
    result?;
    app.error.map_or(Ok(()), Err)
}
