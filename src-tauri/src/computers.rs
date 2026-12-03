//! This PC driving the Drift on another computer in its main window. The other computer is reached the way the Android
//! app reaches one (`drift-remote-client`): a proxy on 127.0.0.1 that pins it serves this build's UI and passes the UI's
//! requests to it with this PC's session. Switching to it points the window at the proxy; switching back returns the
//! window to the page it left, so this PC's own Drift picks up where it was. The proxy starts on first use only.
//! A linked computer can instead have a window of its own (`computer`): the main window then stays on this PC, and
//! opening that computer from anywhere shows its window. The proxy reaches one computer at a time, so there is one.

use std::borrow::Cow;
use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use drift_remote_client::computers::Computers;
use drift_remote_client::{Host, pc, proxy};
use serde::Serialize;
use tauri::{AppHandle, Manager, Url, WebviewUrl, WebviewWindow, WebviewWindowBuilder};
use tauri_plugin_opener::OpenerExt;

/// The label of the window a linked computer has of its own.
const WINDOW: &str = "computer";

/// The main window's way to other computers: the proxy once started, and the page to come back to while it is away.
pub(crate) struct Linked {
    data: PathBuf,
    proxy: tokio::sync::OnceCell<proxy::Proxy>,
    home: Arc<Mutex<Option<Url>>>,
}

/// A linked computer as the switcher lists it.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LinkedComputer {
    id: String,
    name: String,
    address: Option<String>,
    anywhere: bool,
}

/// The linked computers, and whether the sidebar shows them as tabs.
#[derive(Serialize)]
pub(crate) struct LinkedComputers {
    computers: Vec<LinkedComputer>,
    tabs: bool,
}

/// A computer that accepted this PC.
#[derive(Serialize)]
pub(crate) struct Accepted {
    id: String,
    name: String,
}

impl Linked {
    pub(crate) fn new(data: PathBuf) -> Self {
        Self {
            data,
            proxy: tokio::sync::OnceCell::new(),
            home: Arc::default(),
        }
    }

    async fn proxy(&self, app: &AppHandle) -> Result<&proxy::Proxy, String> {
        self.proxy
            .get_or_try_init(|| async {
                let listener = tokio::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
                    .await
                    .map_err(|error| error.to_string())?;
                let port = listener.local_addr().map_err(|error| error.to_string())?.port();
                let desktop = Arc::new(Desktop {
                    app: app.clone(),
                    home: self.home.clone(),
                });
                let computers = Computers::load(self.data.join("computers.json"));
                let shared = proxy::Shared::new(
                    computers,
                    desktop,
                    pc::hex(&secret()),
                    port,
                    self.data.join("computer-ui-storage.json"),
                );
                tauri::async_runtime::spawn(proxy::serve(listener, shared.clone()));

                Ok(shared)
            })
            .await
    }
}

/// This PC as the proxy's host: its own UI build, its name, and its Drift to go back to.
struct Desktop {
    app: AppHandle,
    home: Arc<Mutex<Option<Url>>>,
}

impl Host for Desktop {
    fn asset(&self, path: &str) -> Option<Cow<'static, [u8]>> {
        self.app
            .asset_resolver()
            .get(path.to_string())
            .map(|asset| asset.bytes.into())
    }

    fn device_name(&self) -> String {
        crate::remote::computer_name()
    }

    fn broadcasts(&self) -> Vec<Ipv4Addr> {
        crate::remote::broadcasts()
    }

    fn this_computer(&self) -> Option<String> {
        Some(crate::remote::computer_name())
    }

    fn this_computer_id(&self) -> Option<String> {
        let access = self.app.state::<crate::remote::RemoteAccess>();
        Some(pc::hex(&access.authority()))
    }

    fn show_this_computer(&self) -> Result<bool, String> {
        let window = self.app.get_webview_window("main").ok_or("the main window is closed")?;
        let home = self.home.lock().unwrap().take();
        let Some(home) = home else {
            // The main window never left this PC, so the computer asking is in its own window.
            bring_forward(&window);
            return Ok(false);
        };

        window.navigate(home).map_err(|error| error.to_string())?;
        Ok(true)
    }

    fn open_in_window(&self, entry: &str, name: &str) -> Result<(), String> {
        let entry: Url = entry.parse().map_err(|error: url::ParseError| error.to_string())?;
        open_window(&self.app, entry, name)?;
        let home = self.home.lock().unwrap().take();
        match (home, self.app.get_webview_window("main")) {
            (Some(home), Some(main)) => main.navigate(home).map_err(|error| error.to_string()),
            _ => Ok(()),
        }
    }
}

/// Shows the computer at `entry` in its own window, opening the window beside the main one the first time.
fn open_window(app: &AppHandle, entry: Url, name: &str) -> Result<(), String> {
    let title = format!("{name} - Drift");
    if let Some(window) = app.get_webview_window(WINDOW) {
        let _ = window.set_title(&title);
        window.navigate(entry).map_err(|error| error.to_string())?;
        bring_forward(&window);
        return Ok(());
    }

    let main = app.get_webview_window("main");
    let mut builder = WebviewWindowBuilder::new(app, WINDOW, WebviewUrl::External(entry))
        .title(title)
        .min_inner_size(900.0, 600.0)
        .decorations(false)
        .disable_drag_drop_handler()
        .theme(Some(tauri::Theme::Dark))
        .background_color(tauri::window::Color(0x14, 0x15, 0x17, 0xff));
    match main.as_ref().map(beside) {
        Some(Some((x, y, width, height))) => builder = builder.position(x, y).inner_size(width, height),
        _ => builder = builder.inner_size(1280.0, 820.0).center(),
    }

    let window = builder.build().map_err(|error| error.to_string())?;
    bring_forward(&window);
    Ok(())
}

/// Where a new computer window opens: the main window's size, offset a little so both show, in logical pixels.
fn beside(main: &WebviewWindow) -> Option<(f64, f64, f64, f64)> {
    let scale = main.scale_factor().ok()?;
    let position = main.outer_position().ok()?.to_logical::<f64>(scale);
    let size = main.inner_size().ok()?.to_logical::<f64>(scale);
    Some((position.x + 32.0, position.y + 32.0, size.width, size.height))
}

fn bring_forward(window: &WebviewWindow) {
    let _ = window.unminimize();
    let _ = window.show();
    let _ = window.set_focus();
}

/// Closing the main window quits Drift as before: the computer window closes with it.
pub(crate) fn close_with_main(main: &WebviewWindow) {
    let app = main.app_handle().clone();
    main.on_window_event(move |event| {
        if let tauri::WindowEvent::Destroyed = event
            && let Some(window) = app.get_webview_window(WINDOW)
        {
            let _ = window.close();
        }
    });
}

fn secret() -> [u8; 32] {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).expect("the system random source works");
    bytes
}

#[tauri::command]
pub(crate) async fn computers_list(
    app: AppHandle,
    linked: tauri::State<'_, Linked>,
) -> Result<LinkedComputers, String> {
    let proxy = linked.proxy(&app).await?;
    let computers = proxy.computers.lock().unwrap();
    let list = computers
        .list()
        .iter()
        .map(|computer| LinkedComputer {
            id: computer.id.clone(),
            name: computer.name.clone(),
            address: computer.addresses.first().map(ToString::to_string),
            anywhere: computer.tunnel.is_some(),
        })
        .collect();

    Ok(LinkedComputers {
        computers: list,
        tabs: computers.tabs(),
    })
}

/// Shows each computer as a tab at the top of the sidebar, or stops.
#[tauri::command]
pub(crate) async fn computers_set_tabs(
    app: AppHandle,
    linked: tauri::State<'_, Linked>,
    on: bool,
) -> Result<(), String> {
    let proxy = linked.proxy(&app).await?;
    let saved = proxy.computers.lock().unwrap().set_tabs(on);

    saved.map_err(|error| error.to_string())
}

/// The linked computers that answer now, by id.
#[tauri::command]
pub(crate) async fn computers_online(app: AppHandle, linked: tauri::State<'_, Linked>) -> Result<Vec<String>, String> {
    Ok(linked.proxy(&app).await?.online().await)
}

/// The computers with Remote Access on that answer on this PC's networks.
#[tauri::command]
pub(crate) async fn computers_nearby(
    app: AppHandle,
    linked: tauri::State<'_, Linked>,
) -> Result<Vec<proxy::Nearby>, String> {
    linked.proxy(&app).await?.nearby().await
}

/// Asks the computer at a found or typed address to accept this PC; the code both screens show while it decides.
#[tauri::command]
pub(crate) async fn computers_ask(
    app: AppHandle,
    linked: tauri::State<'_, Linked>,
    address: String,
) -> Result<proxy::Waiting, String> {
    linked.proxy(&app).await?.ask(&address).await
}

/// Waits for the computer asked to answer. Accepted, it is linked; the window stays on this PC until it is opened.
#[tauri::command]
pub(crate) async fn computers_answer(
    app: AppHandle,
    linked: tauri::State<'_, Linked>,
    id: String,
) -> Result<Accepted, String> {
    let proxy = linked.proxy(&app).await?;
    let (id, name) = proxy.answer(&id).await?;
    let _ = proxy.computers.lock().unwrap().set_active(None);

    Ok(Accepted { id, name })
}

/// Stops waiting for a computer's answer, so its user is no longer asked.
#[tauri::command]
pub(crate) async fn computers_cancel(
    app: AppHandle,
    linked: tauri::State<'_, Linked>,
    id: String,
) -> Result<(), String> {
    linked.proxy(&app).await?.cancel(&id).await;

    Ok(())
}

/// Reaches a linked computer, then shows its Drift in the main window in place of this PC's, or in the computer
/// window while there is one.
#[tauri::command]
pub(crate) async fn computers_open(app: AppHandle, linked: tauri::State<'_, Linked>, id: String) -> Result<(), String> {
    let proxy = linked.proxy(&app).await?;
    let computer = proxy.computers.lock().unwrap().get(&id).cloned();
    let computer = computer.ok_or("that computer is not linked")?;
    if let Some(window) = app.get_webview_window(WINDOW) {
        let shown = proxy
            .computers
            .lock()
            .unwrap()
            .active()
            .is_some_and(|active| active.id == id);
        if shown {
            bring_forward(&window);
            return Ok(());
        }
        return proxy.open_in_window(&computer).await;
    }
    proxy.connect(&computer).await.map_err(|error| error.to_string())?;

    let window = app.get_webview_window("main").ok_or("the main window is closed")?;
    let here = window.url().map_err(|error| error.to_string())?;
    *linked.home.lock().unwrap() = Some(here);
    let entry = proxy
        .entry()
        .parse()
        .map_err(|error: url::ParseError| error.to_string())?;

    window.navigate(entry).map_err(|error| error.to_string())
}

/// Reaches a linked computer and shows its Drift in a window of its own; the main window stays on this PC.
#[tauri::command]
pub(crate) async fn computers_open_window(
    app: AppHandle,
    linked: tauri::State<'_, Linked>,
    id: String,
) -> Result<(), String> {
    let proxy = linked.proxy(&app).await?;
    let computer = proxy.computers.lock().unwrap().get(&id).cloned();
    let computer = computer.ok_or("that computer is not linked")?;

    proxy.open_in_window(&computer).await
}

/// Unlinks a computer, signing this PC out of it when it can be reached; its window, if it has one, closes.
#[tauri::command]
pub(crate) async fn computers_forget(
    app: AppHandle,
    linked: tauri::State<'_, Linked>,
    id: String,
) -> Result<(), String> {
    let proxy = linked.proxy(&app).await?;
    let shown = proxy
        .computers
        .lock()
        .unwrap()
        .active()
        .is_some_and(|computer| computer.id == id);
    proxy.forget(&id);
    if shown && let Some(window) = app.get_webview_window(WINDOW) {
        let _ = window.close();
    }

    Ok(())
}

/// Keeps the main window on Drift: a link that would take it to a web page, which another computer's UI can follow
/// because it has no opener of its own, opens in this PC's browser instead.
pub(crate) fn navigation_guard<R: tauri::Runtime>() -> tauri::plugin::TauriPlugin<R> {
    tauri::plugin::Builder::new("navigation-guard")
        .on_navigation(|webview, url| {
            if stays_in_window(url) {
                return true;
            }
            let _ = webview.app_handle().opener().open_url(url.as_str(), None::<&str>);
            false
        })
        .build()
}

/// Drift's own pages: the bundled UI, the dev server and the proxy to another computer all live on this PC.
fn stays_in_window(url: &Url) -> bool {
    if !matches!(url.scheme(), "http" | "https") {
        return true;
    }
    matches!(url.host_str(), Some("tauri.localhost" | "localhost" | "127.0.0.1"))
}

#[cfg(test)]
mod navigation_tests {
    use super::*;

    #[test]
    fn only_web_pages_off_this_pc_leave_the_window() {
        for kept in [
            "http://tauri.localhost/index.html",
            "tauri://localhost/",
            "http://127.0.0.1:51234/#/s/abc",
            "http://localhost:5180/",
            "about:blank",
        ] {
            assert!(stays_in_window(&Url::parse(kept).unwrap()), "{kept}");
        }
        for left in ["https://github.com/kylepelham/anvil", "http://example.com/"] {
            assert!(!stays_in_window(&Url::parse(left).unwrap()), "{left}");
        }
    }
}
