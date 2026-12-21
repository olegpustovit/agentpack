use crate::runtime::{Runtime, SendState, Sending};
use app_core::auth::Auth;
use app_core::conversation::Row;
use app_core::store::Store;
use pxui::images::Images;
use pxui::ui::{Node, Size};
use pxui::{AreaCallbacks, Button, ImageStyle, KeyCode, Label, Mods, TextArea, Ui};

#[derive(Default)]
pub(super) struct LiveView {
    draft: String,
    edited: String,
    crew_draft: Option<Box<str>>,
}

pub(super) enum Action {
    Edited,
    Send { steer: bool, edited: bool },
    Retry(u64),
}

impl LiveView {
    pub fn draw(
        &mut self,
        ui: &mut Ui,
        store: &Store,
        live: &Runtime,
        images: &Images,
    ) -> Option<Action> {
        let mut action = None;
        let selected = live.selected.as_ref();
        let session = selected.and_then(|key| store.session(&key.node, &key.session));
        let available = store.auth == Auth::SignedIn
            && session.is_some_and(|row| {
                row.transport.as_ref() == "acp"
                    && row.conversation_state.as_ref() != "starting"
                    && row.archived_at.is_none()
                    && row.closed_at.is_none()
                    && row.reachable
            });
        let rows = selected
            .and_then(|key| {
                store
                    .cached_chats
                    .iter()
                    .find(|chat| chat.node == key.node && chat.session == key.session)
            })
            .map_or(&[][..], |chat| &chat.rows);
        ui.column(Node::column().h(Size::Grow).gap(6.0), |ui| {
            if let Some(session) = session {
                let name = if session.name.is_empty() {
                    &session.id
                } else {
                    &session.name
                };
                ui.label(name, Label::TITLE);
                if session.archived_at.is_some() {
                    ui.label("Read-only", Label::CAPTION);
                }
            }
            draw_rows(ui, rows, images);
            for send in live.sends.iter().filter(|send| Some(&send.key) == selected || (send.source.is_some() && send.source.as_ref() == selected)) {
                ui.id(send.tag, |ui| {
                    ui.row(Node::row().gap(8.0), |ui| {
                        if send.state == SendState::Pending {
                            if send.source.is_some() {
                                ui.label("Sending to Crew", Label::CAPTION);
                            } else {
                                ui.label(&send.text, Label::BODY);
                                ui.label("Pending", Label::CAPTION);
                            }
                        } else if ui.button("retry", "Retry", &Button::DEFAULT).clicked {
                            action = Some(Action::Retry(send.tag));
                        }
                    });
                });
            }
            if available {
                self.compose(ui, &mut action);
            }
        });
        action
    }

    pub fn draw_crew(
        &mut self,
        ui: &mut Ui,
        rows: &[Row],
        sends: &[Sending],
        thread: Option<&str>,
        can_send: bool,
        images: &Images,
    ) -> Option<Action> {
        let mut action = None;
        ui.column(Node::column().w(Size::Grow).h(Size::Grow).gap(6.0), |ui| {
            draw_rows(ui, rows, images);
            for send in sends
                .iter()
                .filter(|send| send.crew && Some(send.key.session.as_ref()) == thread)
            {
                ui.id(send.tag, |ui| {
                    ui.row(Node::row().gap(8.0), |ui| {
                        ui.label(&send.text, Label::BODY);
                        if send.state == SendState::Pending {
                            ui.label("Pending", Label::CAPTION);
                        } else if ui.button("retry", "Retry", &Button::DEFAULT).clicked {
                            action = Some(Action::Retry(send.tag));
                        }
                    });
                });
            }
            if can_send {
                self.compose(ui, &mut action);
            }
        });
        action
    }

    pub fn crew_target(&mut self, target: Option<&str>) {
        if self.crew_draft.as_deref() != target {
            self.clear();
            self.crew_draft = target.map(Box::from);
        }
    }

    fn compose(&mut self, ui: &mut Ui, action: &mut Option<Action>) {
        let enter = ui.key_pressed(KeyCode::Enter, Mods::NONE);
        let steer = ui.key_pressed(KeyCode::Enter, Mods::META);
        ui.row(Node::row().gap(8.0), |ui| {
            let area = ui.text_area(
                "message",
                &self.draft,
                Node::DEFAULT.w(Size::Grow).h_px(64.0),
                &TextArea::DEFAULT.wrap(true).name("Message"),
                &AreaCallbacks::DEFAULT,
            );
            let submitted = area.response.focused && (enter || steer || area.submitted);
            let edited = area.changed.is_some();
            if let Some(text) = area.changed {
                self.edited.clear();
                self.edited.push_str(text);
                *action = Some(Action::Edited);
            }
            let clicked = ui.button("send", "Send", &Button::DEFAULT).clicked;
            if clicked || submitted {
                *action = Some(Action::Send {
                    steer: !clicked && steer,
                    edited,
                });
            }
        });
    }

    pub fn apply_crew(
        &mut self,
        action: Action,
        runtime: &mut Runtime,
        thread: Option<&str>,
        agent: Option<&str>,
    ) {
        match action {
            Action::Edited => std::mem::swap(&mut self.draft, &mut self.edited),
            Action::Send { edited, .. } => {
                if edited {
                    std::mem::swap(&mut self.draft, &mut self.edited);
                }
                if runtime.send_crew(thread, agent, &self.draft) {
                    self.draft.clear();
                }
            }
            Action::Retry(tag) => runtime.retry(tag),
        }
    }

    pub fn clear(&mut self) {
        self.draft.clear();
        self.edited.clear();
    }

    pub fn apply(&mut self, action: Action, runtime: &mut Runtime, store: &Store, crew: &app_ui::crew::Crew) {
        match action {
            Action::Edited => std::mem::swap(&mut self.draft, &mut self.edited),
            Action::Send { steer, edited } => {
                if edited {
                    std::mem::swap(&mut self.draft, &mut self.edited);
                }
                if runtime.dispatch_mention(crew, store, &self.draft).unwrap_or_else(|| runtime.send(&self.draft, steer)) {
                    self.draft.clear();
                }
            }
            Action::Retry(tag) => runtime.retry(tag),
        }
    }
}

pub(super) fn draw_rows(ui: &mut Ui, rows: &[Row], images: &Images) {
    ui.list("chat", rows.len(), 56.0, &|i| rows[i].id as i64, |ui, i| {
        let row = &rows[i];
        ui.column(Node::column(), |ui| {
            if !row.title.is_empty() {
                ui.label(&row.title, Label::CAPTION);
            }
            if !row.text.is_empty() {
                ui.label(&row.text, crate::chat_text::REPLY_TEXT);
            }
            if let Some(image) = &row.image {
                let id = image
                    .sha
                    .get(..16)
                    .and_then(|hex| u64::from_str_radix(hex, 16).ok());
                if let Some(pixels) =
                    id.and_then(|id| images.get((id as usize).max(1), &image.sha, 126.0, None))
                {
                    let _ = ui.image(
                        "attachment",
                        &image.name,
                        &pixels,
                        &ImageStyle::DEFAULT.w_px(126.0).h_px(44.0),
                    );
                } else if let Some(size) = image.size {
                    ui.label_fmt(
                        format_args!("{} · {} bytes", image.name, size),
                        Label::CAPTION,
                    );
                } else {
                    ui.label(&image.name, Label::CAPTION);
                }
            }
        });
    });
}
