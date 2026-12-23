//! The Connect menu: Claude and Codex, each set up at a click to drive this
//! window, and the switch that lets them. What it does is what `profold mcp`
//! does from a terminal.

use super::*;
use crate::connect::{self, Client, State};
use crate::link;

/// Something to say to one, to see what it is for.
const EXAMPLE: &str = "Overlay 1MBN on chain A of 4HHB in profold and tell me where they differ.";

#[derive(Default)]
pub(super) struct Agents {
    /// Each client's, in `Client::ALL`'s order, once looked up.
    pub(super) states: Option<[State; 3]>,
    /// The one being connected.
    busy: Option<Client>,
    /// How that went, and whether it did.
    said: Option<(bool, String)>,
    copied: bool,
}

/// How each client stands, and connecting one. A test touches nobody's
/// settings.
fn look() -> [State; 3] {
    match cfg!(test) {
        true => [State::Ready, State::Missing, State::Connected],
        false => Client::ALL.map(|(_, client)| connect::state(client)),
    }
}

fn set_up(client: Client) -> anyhow::Result<()> {
    if !cfg!(test) {
        connect::connect(client)?;
    }
    // On only once there is someone to be on for.
    link::switch(&home()?, true)
}

/// Where the switch is; for a test, somewhere of its own.
pub(super) fn home() -> anyhow::Result<PathBuf> {
    if cfg!(test) {
        let name = format!("profold-agents-{}", std::process::id());
        return Ok(std::env::temp_dir().join(name));
    }
    link::dir().ok_or_else(|| anyhow::anyhow!("there is no home folder"))
}

impl Viewer {
    /// Look up how the clients stand, away from the window: one of them has
    /// to be asked, which takes a moment.
    pub(super) fn look_for_agents(&mut self, cx: &mut Context<Self>) {
        self.agents.said = None;
        self.agents.copied = false;
        let looked = cx.background_executor().spawn(async { look() });
        cx.spawn(async move |this, cx| {
            let states = looked.await;
            let _ = this.update(cx, |this, cx| {
                this.agents.states = Some(states);
                cx.notify();
            });
        })
        .detach();
    }

    fn connect_agent(&mut self, client: Client, cx: &mut Context<Self>) {
        if self.agents.busy.is_some() {
            return;
        }
        self.agents.busy = Some(client);
        self.agents.said = None;
        cx.notify();
        let work = cx.background_executor().spawn(async move {
            let done = set_up(client);
            (done, look())
        });
        cx.spawn(async move |this, cx| {
            let (done, mut states) = work.await;
            link::refresh();
            let _ = this.update(cx, |this, cx| {
                if cfg!(test) {
                    states[client as usize] = State::Connected;
                }
                this.agents.busy = None;
                this.agents.states = Some(states);
                this.agents.said = Some(match done {
                    Ok(()) => (true, client.next().into()),
                    Err(e) => (false, format!("{e:#}")),
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn let_agents(&mut self, on: bool, cx: &mut Context<Self>) {
        if let Err(e) = home().and_then(|dir| link::switch(&dir, on)) {
            self.agents.said = Some((false, format!("{e:#}")));
        }
        link::refresh();
        cx.notify();
    }

    /// The menu under its button, kept inside a narrow window.
    pub(super) fn agents_tab(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let open = self.open == Some(Dropdown::Agents);
        div()
            .relative()
            .child(
                tab("connect", "Connect", open)
                    .debug_selector(|| "tab-connect".into())
                    .on_click(cx.listener(|this, _, _, cx| this.toggle(Dropdown::Agents, cx))),
            )
            .when(open, |d| {
                d.child(
                    div().absolute().top_0().left_0().child(
                        deferred(
                            gpui::anchored()
                                .offset(gpui::point(px(-3.), px(24.)))
                                .snap_to_window_with_margin(px(8.))
                                .child(self.agents_menu(cx).relative().top_0().left_0()),
                        )
                        .with_priority(2),
                    ),
                )
            })
    }

    fn agents_menu(&self, cx: &mut Context<Self>) -> gpui::Div {
        let on = home().is_ok_and(|dir| link::enabled(&dir));
        let words = |text: SharedString| {
            div()
                .text_size(px(10.5))
                .line_height(px(15.))
                .text_color(theme::muted())
                .child(text)
        };
        let button = |id: &'static str, text: &'static str| {
            div()
                .id(id)
                .debug_selector(move || id.into())
                .flex_none()
                .px(px(9.))
                .py(px(3.))
                .rounded(px(6.))
                .text_size(px(10.5))
                .cursor_pointer()
                .child(text)
        };
        let quiet = |text: &'static str| {
            div()
                .flex_none()
                .py(px(3.))
                .text_size(px(10.5))
                .text_color(theme::muted())
                .child(text)
                .into_any_element()
        };

        let rows = Client::ALL
            .into_iter()
            .enumerate()
            .map(|(i, (name, client))| {
                let state = self.agents.states.map(|s| s[i]);
                let act = match state {
                    _ if self.agents.busy == Some(client) => quiet("Connecting…"),
                    None => quiet("Looking…"),
                    // Set up, but nothing gets through with the switch off.
                    Some(State::Connected) if on => quiet("✓ Connected"),
                    Some(State::Connected) => quiet("Connected · off"),
                    Some(State::Missing) => button(["get-0", "get-1", "get-2"][i], "Get it ↗")
                        .text_color(theme::muted())
                        .hover(|s| s.bg(theme::sunken()).text_color(theme::ink()))
                        .on_click(move |_, _, cx| cx.open_url(client.site()))
                        .into_any_element(),
                    Some(ready) => button(
                        ["connect-0", "connect-1", "connect-2"][i],
                        match ready {
                            State::Elsewhere => "Use this profold",
                            _ => "Connect",
                        },
                    )
                    .bg(theme::ink())
                    .text_color(theme::paper())
                    .hover(|s| s.opacity(0.85))
                    .on_click(cx.listener(move |this, _, _, cx| this.connect_agent(client, cx)))
                    .into_any_element(),
                };
                div()
                    .id(name)
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(px(28.))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(theme::text())
                            .child(client.label()),
                    )
                    .child(act)
            });

        let half = |id: &'static str, text: &'static str, chosen: bool, to: bool| {
            button(id, text)
                .when(chosen, |d| {
                    d.bg(theme::surface()).text_color(theme::ink()).shadow_sm()
                })
                .when(!chosen, |d| d.text_color(theme::muted()))
                .on_click(cx.listener(move |this, _, _, cx| this.let_agents(to, cx)))
        };
        let copied = self.agents.copied;

        menu(296.)
            .p(px(12.))
            .gap(px(0.))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.open = None;
                cx.notify();
            }))
            .child(
                div()
                    .text_size(px(12.5))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(theme::ink())
                    .child("Use profold by asking"),
            )
            .child(
                words(
                    "Claude or Codex works this window while you watch, on the plan you are \
                     signed in with there. No API key."
                        .into(),
                )
                .pt(px(3.))
                .pb(px(8.)),
            )
            .children(rows)
            .when_some(self.agents.said.clone(), |d, (fine, said)| {
                d.child(
                    words(said.into())
                        .debug_selector(|| "agents-said".into())
                        .mt(px(6.))
                        .px(px(9.))
                        .py(px(7.))
                        .rounded(px(7.))
                        .bg(theme::sunken())
                        .text_color(if fine { theme::text() } else { theme::danger() }),
                )
            })
            .child(div().my(px(9.)).h(px(1.)).bg(theme::border()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(theme::text())
                            .child("Let them use this window"),
                    )
                    .child(
                        div()
                            .flex()
                            .p(px(2.))
                            .rounded(px(8.))
                            .bg(theme::sunken())
                            .child(half("agents-off", "Off", !on, false))
                            .child(half("agents-on", "On", on, true)),
                    ),
            )
            .child(div().my(px(9.)).h(px(1.)).bg(theme::border()))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(words("Then ask, for example".into()))
                    .child(
                        button("copy-example", if copied { "Copied" } else { "Copy" })
                            .text_color(theme::muted())
                            .hover(|s| s.bg(theme::sunken()).text_color(theme::ink()))
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                    EXAMPLE.into(),
                                ));
                                this.agents.copied = true;
                                cx.notify();
                            })),
                    ),
            )
            .child(words(format!("“{EXAMPLE}”").into()).text_color(theme::text()))
    }

    /// Open the menu from the app's own menu bar.
    pub fn show_agents(&mut self, cx: &mut Context<Self>) {
        if self.open != Some(Dropdown::Agents) {
            self.toggle(Dropdown::Agents, cx);
        }
    }
}
