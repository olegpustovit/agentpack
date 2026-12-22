mod composer;
#[cfg(any(test, feature = "fixtures"))]
mod config;
#[cfg(any(test, feature = "fixtures"))]
mod fixture_view;
#[cfg(any(test, feature = "fixtures"))]
pub use fixture_view::{Action, ChatView};
mod live_rows;
mod markdown;
pub use live_rows::LiveRows;
mod panels;
mod requests;
mod review;
mod rows;
mod state;
pub use state::working;
pub(crate) use state::working_detail;

pub use composer::{Composer, Edit as ComposerAction};
#[cfg(any(test, feature = "fixtures"))]
pub use config::ConfigAction;
pub use panels::{inspector, live_goal_header, Goal, GoalAction, Inspection, Panel};
use pxui::Label;
pub use requests::{Answer, Dock, RequestAction, Value};
pub use review::{Review, ReviewAction};

const REPLY_LINE_HEIGHT: f32 = 16.8;
const ROW_PADDING_Y: f32 = 5.0;
pub const REPLY_TEXT: Label = Label::BODY
    .wrap()
    .grow()
    .pad(0.0)
    .line_height(REPLY_LINE_HEIGHT);

const ROW_ESTIMATE: f32 = REPLY_LINE_HEIGHT + 2.0 * ROW_PADDING_Y;
const END_LINE: f32 = 1.0;
const END_TOLERANCE: f32 = 8.0;
