use app_core::store::Store;
use app_core::{text, text::Text};
use pxui::ui::MenuItem;
use pxui::{Point, Ui};
use smallvec::SmallVec;

use super::build_list::{machine_name, project_directory, project_label};
use super::new_session::LOCAL;
use crate::kit;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Launch { Chat, Terminal, Worktree }

type Place = (Box<str>, Box<str>);

struct Recent<'a> {
    key: &'a str,
    name: &'a str,
    machine: &'a str,
    node: &'a str,
    folder: &'a str,
    used: &'a str,
    worktree: bool,
}

impl Recent<'_> {
    fn place(&self) -> Place { (self.node.into(), self.folder.into()) }
}

pub(super) struct NewMenu {
    at: Point,
    worktree: Option<Place>,
    recent: SmallVec<[(Text, Place); 7]>,
}

impl NewMenu {
    pub fn new(at: Point, store: &Store) -> Self {
        let own = store.status.as_ref().and_then(|status| status.node_name.as_deref()).unwrap_or("this machine");
        let local = store.projects.iter().filter(|row| row.available && !row.last_used.is_empty()).map(|row| Recent {
            key: row.key.as_deref().or(row.project_origin.as_deref()).unwrap_or(&row.name),
            name: if row.name.is_empty() { &row.directory } else { &row.name },
            machine: own, node: LOCAL, folder: &row.directory, used: &row.last_used,
            worktree: row.worktree_base || row.checkouts.iter().flatten()
                .any(|checkout| checkout.directory == row.directory && super::new_session::worktree_checkout(checkout)),
        });
        let peers = store.sessions.iter().filter(|row| row.reachable && row.archived_at.is_none() && row.transport.as_ref() != "shell").filter_map(|row| {
            let peer = store.gateways.iter().find(|peer| peer.id == row.node_id && peer.online)?;
            let folder = project_directory(row);
            if folder.is_empty() { return None; }
            let name = project_label(row);
            Some(Recent {
                key: if row.project_key.is_empty() { name } else { &row.project_key },
                name, machine: machine_name(store, row), node: &peer.id, folder,
                used: row.last_used.as_deref().or(row.started_at.as_deref())?,
                worktree: row.worktree_of.as_ref().is_some_and(|folder| !folder.is_empty()),
            })
        });
        let mut rows: Vec<_> = local.chain(peers).collect();
        rows.sort_by(|a, b| b.used.cmp(a.used).then_with(|| a.name.cmp(b.name)));
        let mut recent = SmallVec::new();
        let mut projects: SmallVec<[&str; 7]> = SmallVec::new();
        for row in &rows {
            if projects.contains(&row.key) { continue; }
            let label = if rows.iter().any(|other| other.key != row.key && other.name == row.name) {
                text!("New chat in {} · {} · {}", row.name, row.machine, row.folder)
            } else { text!("New chat in {}", row.name) };
            projects.push(row.key);
            recent.push((label, row.place()));
            if recent.len() == 7 { break; }
        }
        let worktree = rows.iter().find(|row| row.worktree).map(Recent::place);
        Self { at, worktree, recent }
    }

    pub fn draw(&self, ui: &mut Ui) -> Option<Option<usize>> {
        let mut items: SmallVec<[MenuItem<'_>; 11]> = ["New chat", "New terminal", "New in worktree"].into_iter().map(MenuItem::new).collect();
        if !self.recent.is_empty() {
            items.push(MenuItem::new(""));
            items.extend(self.recent.iter().map(|(label, _)| MenuItem::new(label)));
        }
        let answer = kit::menu(ui, "new-session-menu", self.at, "New session", &items);
        answer.chosen.map(Some).or_else(|| answer.dismissed.then_some(None))
    }

    pub fn choose(self, index: usize) -> Option<(Launch, Option<Place>)> {
        Some(match index {
            0 => (Launch::Chat, None),
            1 => (Launch::Terminal, None),
            2 => (Launch::Worktree, self.worktree),
            3 => return None,
            _ => (Launch::Chat, Some(self.recent.into_iter().nth(index - 4)?.1)),
        })
    }
}

#[test]
fn build_new_menu_offers_launch_kinds_and_recent_checkouts() {
    use app_core::readers::sessions::{Checkout, Project};
    use app_core::store::SessionRow;
    let row = |id: &str, machine: &str, directory: &str, when: &str| SessionRow {
        id: id.into(), node_id: machine.into(), directory: directory.into(), reachable: true, transport: "acp".into(), last_used: Some(when.into()), ..Default::default()
    };
    let store = Store {
        gateways: vec![app_core::store::Gateway { id: "peer".into(), online: true, ..Default::default() }],
        sessions: vec![row("recent", "peer", "/work/recent", "2"), row("offline", "off", "/work/off", "3")],
        projects: vec![Project { directory: "/work/old".into(), name: "old".into(), last_used: "1".into(), available: true, checkouts: Some(vec![Checkout {
            directory: "/work/old".into(), branch: Some("main".into()), ..Default::default()
        }]), ..Default::default() }],
        ..Default::default()
    };
    let menu = || NewMenu::new(Point::new(0.0, 0.0), &store);
    assert_eq!(menu().choose(0), Some((Launch::Chat, None)));
    assert_eq!(menu().choose(1), Some((Launch::Terminal, None)));
    assert_eq!(menu().choose(2), Some((Launch::Worktree, Some((LOCAL.into(), "/work/old".into())))));
    assert_eq!(&*menu().recent[0].0, "New chat in recent");
    assert_eq!(menu().choose(4), Some((Launch::Chat, Some(("peer".into(), "/work/recent".into())))));
    assert_eq!(menu().recent.len(), 2);
}
