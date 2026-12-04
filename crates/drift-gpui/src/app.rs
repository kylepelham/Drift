//! The window: sidebar, chat header, transcript and composer, kept in step with the engine's events.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use drift_engine::event::{Event, SessionStatus};
use drift_engine::session::types::{Session, Visibility};
use drift_engine::store::Workspace;
use gpui_kit::component::input::{InputEvent, TextareaState};
use gpui_kit::{
    AppContext as _, Bounds, Context, Entity, Image, ImageFormat, InteractiveElement as _, IntoElement,
    ParentElement as _, Render, Styled as _, Subscription, TitlebarOptions, Window, WindowBounds, WindowControlArea,
    WindowOptions, div, img, px, size, svg,
};
use tokio::sync::broadcast::error::RecvError;

use crate::Args;
use crate::bridge::Bridge;
use crate::palette;
use crate::transcript::Transcript;

const LOGO: &[u8] = include_bytes!("../../../src/assets/logo.svg");

pub struct WorkspaceEntry {
    pub info: Workspace,
    pub icon: Option<Arc<Image>>,
    pub sessions: Vec<Session>,
    /// How many of its conversations the sidebar lists before "Load more".
    pub shown: usize,
}

pub struct Shell {
    pub bridge: Bridge,
    pub workspaces: Vec<WorkspaceEntry>,
    pub selected_workspace: Option<String>,
    pub transcript: Entity<Transcript>,
    pub composer: Entity<TextareaState>,
    pub running: HashSet<String>,
    pub logo: Arc<Image>,
    /// What the composer's placeholder says now, so it is set only when that changes.
    pub placeholder: &'static str,
    _subscriptions: Vec<Subscription>,
}

pub fn run(bridge: Bridge, args: Args) {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            palette::apply(cx);
            let options = WindowOptions {
                titlebar: Some(TitlebarOptions {
                    title: Some("Drift".into()),
                    appears_transparent: true,
                    traffic_light_position: None,
                }),
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1280.), px(820.)),
                    cx,
                ))),
                window_min_size: Some(size(px(900.), px(560.))),
                ..Default::default()
            };
            gpui_kit::open_window(options, cx, move |window, cx| {
                cx.new(|cx| Shell::new(bridge, &args, window, cx))
            })
            .expect("the window opens");
        });
}

impl Shell {
    fn new(bridge: Bridge, args: &Args, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let transcript = cx.new(|cx| Transcript::new(bridge.clone(), cx));
        let composer = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("Ask anything...")
                .auto_grow(1, 8)
                .submit_on_enter(true)
        });
        let submitted = cx.subscribe_in(&composer, window, |this, _, event: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { shift: false, .. } = event {
                this.send(window, cx);
            }
        });

        let workspaces = bridge
            .workspaces()
            .into_iter()
            .map(|info| WorkspaceEntry {
                icon: workspace_icon(&info.icon),
                sessions: bridge.sessions(&info.id),
                shown: 5,
                info,
            })
            .collect::<Vec<_>>();
        let running = workspaces
            .iter()
            .flat_map(|entry| &entry.sessions)
            .filter(|session| bridge.is_running(&session.id))
            .map(|session| session.id.clone())
            .collect();

        let mut shell = Self {
            bridge,
            workspaces,
            selected_workspace: None,
            transcript,
            composer,
            running,
            logo: Arc::new(Image::from_bytes(ImageFormat::Svg, LOGO.to_vec())),
            placeholder: "Ask anything...",
            _subscriptions: vec![submitted],
        };
        shell.listen(cx);
        if let Some(id) = args.session.clone() {
            if let Some(prompt) = args.prompt.clone() {
                shell.bridge.submit(&id, prompt);
            }
            shell.open(Some(id), window, cx);
        }
        if let Some(path) = args.snapshot.clone() {
            snapshot(path, args.wait, window, cx);
        }
        shell
    }

    /// Follows the engine's events for as long as the window lives.
    fn listen(&self, cx: &mut Context<Self>) {
        let mut events = self.bridge.events();
        cx.spawn(async move |this, cx| {
            loop {
                let event = match events.recv().await {
                    Ok(envelope) => Some(envelope.event),
                    Err(RecvError::Lagged(_)) => None,
                    Err(RecvError::Closed) => break,
                };
                let applied = this.update(cx, |this, cx| match event {
                    Some(event) => this.on_event(event, cx),
                    None => this.reopen(cx),
                });
                if applied.is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    fn on_event(&mut self, event: Event, cx: &mut Context<Self>) {
        match &event {
            Event::SessionCreated { session } | Event::SessionUpdated { session } => self.put_session(session),
            Event::SessionDeleted { session_id } => {
                for entry in &mut self.workspaces {
                    entry.sessions.retain(|session| session.id != *session_id);
                }
            }
            Event::SessionStatusChanged { session_id, status } => {
                let running = *status == SessionStatus::Running;
                if running {
                    self.running.insert(session_id.clone());
                } else {
                    self.running.remove(session_id);
                }
                self.transcript.update(cx, |transcript, cx| {
                    if transcript.session_id() == Some(session_id.as_str()) {
                        transcript.set_running(running, cx);
                    }
                });
            }
            Event::WorkspaceCreated { workspace } => self.workspaces.insert(
                0,
                WorkspaceEntry {
                    info: workspace.clone(),
                    icon: workspace_icon(&workspace.icon),
                    sessions: Vec::new(),
                    shown: 5,
                },
            ),
            _ => {
                self.transcript
                    .update(cx, |transcript, cx| transcript.apply(&event, cx));
                return;
            }
        }
        cx.notify();
    }

    /// Too many events went by to apply one by one: reads the open conversation again.
    fn reopen(&mut self, cx: &mut Context<Self>) {
        let open = self.open_session(cx);
        self.transcript.update(cx, |transcript, cx| transcript.open(open, cx));
    }

    fn put_session(&mut self, session: &Session) {
        if session.visibility != Visibility::Sibling || session.archived_at.is_some() {
            return;
        }
        let Some(entry) = self
            .workspaces
            .iter_mut()
            .find(|entry| entry.info.id == session.workspace_id)
        else {
            return;
        };
        entry.sessions.retain(|known| known.id != session.id);
        entry.sessions.push(session.clone());
        entry
            .sessions
            .sort_by_key(|session| std::cmp::Reverse(session.updated_at));
    }

    pub fn open_session(&self, cx: &Context<Self>) -> Option<String> {
        self.transcript.read(cx).session_id().map(str::to_string)
    }

    pub fn session(&self, id: &str) -> Option<&Session> {
        self.workspaces
            .iter()
            .flat_map(|entry| &entry.sessions)
            .find(|session| session.id == id)
    }

    pub fn open(&mut self, id: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = &id {
            self.selected_workspace = self
                .session(id)
                .map(|session| session.workspace_id.clone())
                .or_else(|| {
                    self.bridge
                        .engine
                        .store
                        .session(id)
                        .ok()
                        .flatten()
                        .map(|session| session.workspace_id)
                });
        }
        let running = id.as_deref().is_some_and(|id| self.running.contains(id));
        self.transcript.update(cx, |transcript, cx| {
            transcript.open(id, cx);
            transcript.set_running(running, cx);
        });
        self.composer.update(cx, |composer, cx| composer.focus(window, cx));
        cx.notify();
    }

    /// A workspace with no conversation open: the composer starts a new one there.
    pub fn new_chat(&mut self, workspace_id: String, window: &mut Window, cx: &mut Context<Self>) {
        self.selected_workspace = Some(workspace_id);
        self.open(None, window, cx);
    }

    pub fn show_more(&mut self, workspace_id: &str, cx: &mut Context<Self>) {
        if let Some(entry) = self.workspaces.iter_mut().find(|entry| entry.info.id == workspace_id) {
            entry.shown += 10;
            cx.notify();
        }
    }

    pub fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.composer.read(cx).value().trim().to_string();
        if text.is_empty() {
            return;
        }
        let session = match self.open_session(cx) {
            Some(id) => id,
            None => {
                let Some(workspace) = self.selected_workspace.clone() else {
                    return;
                };
                let Some(created) = self.bridge.new_session(&workspace) else {
                    return;
                };
                self.put_session(&created);
                self.open(Some(created.id.clone()), window, cx);
                created.id
            }
        };
        self.composer
            .update(cx, |composer, cx| composer.set_value("", window, cx));
        self.bridge.submit(&session, text);
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.open_session(cx) {
            self.bridge.stop(&id);
        }
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let title = self
            .open_session(cx)
            .and_then(|id| self.session(&id).map(|session| session.title.clone()))
            .map(|title| {
                if title.is_empty() {
                    "New chat".to_string()
                } else {
                    title
                }
            });
        div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .h(px(44.))
            .pl(px(16.))
            .border_b_1()
            .border_color(palette::edge_soft())
            .children(title.map(|title| {
                div()
                    .min_w_0()
                    .max_w(px(560.))
                    .truncate()
                    .text_size(px(14.))
                    .text_color(palette::ink())
                    .child(title)
            }))
            .child(
                div()
                    .id("header-drag")
                    .flex_1()
                    .h_full()
                    .window_control_area(WindowControlArea::Drag),
            )
            .child(header_icon("icons/search.svg"))
            .child(header_icon("icons/file-diff.svg"))
            .child(header_icon("icons/globe.svg"))
            .child(div().w(px(8.)))
            .child(window_button("min", "icons/minus.svg", WindowControlArea::Min, false))
            .child(window_button("max", "icons/square.svg", WindowControlArea::Max, false))
            .child(window_button("close", "icons/x.svg", WindowControlArea::Close, true))
    }

    fn render_empty(&self) -> impl IntoElement {
        let (line, tagline) = match self.selected_workspace {
            Some(_) => ("What should we build?", "Ask anything below."),
            None => (
                "Add or select a workspace on the left to start.",
                "Today's bug is tomorrow's war story.",
            ),
        };
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .child(img(self.logo.clone()).size(px(56.)))
            .child(
                div()
                    .mt(px(16.))
                    .text_size(px(14.))
                    .text_color(palette::ink())
                    .child(line),
            )
            .child(div().text_size(px(12.)).text_color(palette::ink_faint()).child(tagline))
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let open = self.open_session(cx).is_some();
        let chat = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(palette::bg())
            .child(self.render_header(cx))
            .child(match open {
                true => div()
                    .flex_1()
                    .min_h_0()
                    .child(self.transcript.clone())
                    .into_any_element(),
                false => self.render_empty().into_any_element(),
            })
            .child(crate::composer::render(self, window, cx));

        div()
            .flex()
            .size_full()
            .font_family(palette::UI_FONT)
            .text_color(palette::ink())
            .bg(palette::bg())
            .child(crate::sidebar::render(self, cx))
            .child(chat)
    }
}

fn header_icon(path: &'static str) -> impl IntoElement {
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .size(px(28.))
        .ml(px(8.))
        .rounded(px(6.))
        .hover(|button| button.bg(palette::raised()))
        .child(svg().path(path).size(px(14.)).text_color(palette::ink_faint()))
}

fn window_button(id: &'static str, path: &'static str, area: WindowControlArea, danger: bool) -> impl IntoElement {
    div()
        .id(id)
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .w(px(44.))
        .h_full()
        .window_control_area(area)
        .hover(move |button| match danger {
            true => button.bg(palette::danger()),
            false => button.bg(palette::raised()),
        })
        .child(svg().path(path).size(px(13.)).text_color(palette::ink_faint()))
}

/// A workspace's own icon from its `data:` URL, when it has one.
fn workspace_icon(icon: &str) -> Option<Arc<Image>> {
    use base64::Engine as _;
    let (head, data) = icon.strip_prefix("data:")?.split_once(',')?;
    let format = match head.split(';').next()? {
        "image/png" => ImageFormat::Png,
        "image/webp" => ImageFormat::Webp,
        "image/jpeg" => ImageFormat::Jpeg,
        "image/svg+xml" => ImageFormat::Svg,
        "image/gif" => ImageFormat::Gif,
        _ => return None,
    };
    let bytes = base64::engine::general_purpose::STANDARD.decode(data).ok()?;
    Some(Arc::new(Image::from_bytes(format, bytes)))
}

/// `--snapshot`: draws the window offscreen to a PNG once the conversation has loaded, then quits.
#[cfg(feature = "snapshot")]
fn snapshot(path: std::path::PathBuf, wait: u64, window: &mut Window, cx: &mut Context<Shell>) {
    cx.spawn_in(window, async move |_, cx| {
        cx.background_executor().timer(Duration::from_secs(wait)).await;
        cx.update(|window, cx| {
            window.refresh();
            match window.render_to_image() {
                Ok(image) => match image.save(&path) {
                    Ok(()) => println!("snapshot {}", path.display()),
                    Err(error) => eprintln!("drift-gpui: snapshot: {error}"),
                },
                Err(error) => eprintln!("drift-gpui: snapshot: {error}"),
            }
            cx.quit();
        })
        .ok();
    })
    .detach();
}

#[cfg(not(feature = "snapshot"))]
fn snapshot(_: std::path::PathBuf, _: u64, _: &mut Window, _: &mut Context<Shell>) {
    eprintln!("drift-gpui: --snapshot needs a build with --features snapshot");
    let _ = Duration::ZERO;
}
