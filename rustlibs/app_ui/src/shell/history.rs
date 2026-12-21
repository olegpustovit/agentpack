use app_core::client::{Error, ErrorKind};
use pxui::{Button, Label, Ui};

#[derive(Default)]
pub(super) struct Paging {
    ready: bool,
    loading: bool,
    more: bool,
    next: Box<str>,
    error: Option<Error>,
    loading_rows: crate::LoadingRows,
}

impl Paging {
    pub(super) fn take_request(&mut self, shown: bool) -> Option<Option<Box<str>>> {
        if !shown || self.loading || (self.ready && !self.more) {
            return None;
        }
        self.loading = true;
        self.more = false;
        self.error = None;
        Some((!self.next.is_empty()).then(|| self.next.clone()))
    }

    pub(super) fn finish(&mut self, result: Result<Box<str>, Error>) {
        self.ready = true;
        self.loading = false;
        self.loading_rows = Default::default();
        match result {
            Ok(next) => self.next = next,
            Err(error) => self.error = Some(error),
        }
    }

    pub(super) fn draw(&mut self, ui: &mut Ui) -> bool {
        if let Some(error) = &self.error {
            if matches!(error.kind, ErrorKind::NeedsUpdate | ErrorKind::Status(404)) {
                ui.label("Update agentpack to find older chats.", Label::CAPTION);
            } else {
                ui.label("Couldn't load older chats.", Label::CAPTION);
                if let Some(trace) = &error.trace {
                    ui.label(trace, Label::CAPTION);
                }
                self.more = ui
                    .button("retry-history", "Retry", &Button::DEFAULT)
                    .clicked;
            }
        } else if self.loading {
            self.loading_rows.draw(ui, true, "Loading older chats");
        } else if !self.next.is_empty() {
            self.more = ui
                .button("find-older", "Find older", &Button::DEFAULT)
                .clicked;
        }
        self.more
    }
}

#[cfg(test)]
#[test]
fn history_paging_retries_the_same_cursor() {
    let mut paging = Paging::default();
    assert_eq!(paging.take_request(false), None);
    assert_eq!(paging.take_request(true), Some(None));
    assert_eq!(paging.take_request(true), None);
    paging.finish(Ok("oldest".into()));
    assert_eq!(paging.take_request(true), None);
    paging.more = true;
    assert_eq!(paging.take_request(true), Some(Some("oldest".into())));
    paging.finish(Err(ErrorKind::Unreachable.into()));
    paging.more = true;
    assert_eq!(paging.take_request(true), Some(Some("oldest".into())));
}
