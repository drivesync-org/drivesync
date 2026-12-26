//! Keeps the rows of the open page in step with the account.
//!
//! A row stays where it is while its problem lasts. An answered deletion shows that it is being
//! applied, and a problem that ended shows its result for a moment before leaving, so that the
//! user sees what became of the answer without reopening the page.
use super::super::remedies::same;
use adw::{
    gtk::{self, glib},
    prelude::*,
};
use drivesync_engine::{sync_view::RootView, SynchronizationIssueKind, SynchronizationItem};
use gettextrs::gettext;
use std::time::Duration;

pub(super) const INTERVAL: Duration = Duration::from_millis(500);
/// Samples without the problem before it counts as solved: it can leave the list for an instant
/// while the item is analyzed again.
const ABSENT: u8 = 3;
/// Samples during which the result of a solved problem stays on the page.
const SHOWN: u8 = 7;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Section {
    Attention,
    Automatic,
    Information,
    History,
}

/// What makes two samples show the same problem.
#[derive(Clone, Debug)]
pub(super) enum Subject {
    Item(SynchronizationItem, SynchronizationIssueKind),
    Other(String),
}

impl PartialEq for Subject {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Item(a, first), Self::Item(b, second)) => first == second && same(a, b),
            (Self::Other(a), Self::Other(b)) => a == b,
            _ => false,
        }
    }
}

/// A problem of the current sample. The widget is only built when the page does not show it yet.
pub(super) struct Entry<'a> {
    pub(super) section: Section,
    pub(super) subject: Subject,
    pub(super) name: Option<String>,
    pub(super) build: Box<dyn Fn() -> gtk::Widget + 'a>,
}

enum Phase {
    Open {
        absent: u8,
    },
    /// The answer of the user is being applied.
    Applying {
        allow: bool,
        absent: u8,
    },
    Ended {
        remaining: u8,
    },
}

struct Shown {
    section: Section,
    subject: Subject,
    name: Option<String>,
    widget: gtk::Widget,
    phase: Phase,
}

pub(super) struct Board {
    pub(super) groups: [adw::PreferencesGroup; 4],
    shown: Vec<Shown>,
}

/// Whether the account still has anything to do or to verify about `item`.
pub(super) fn busy(root: &RootView, item: &SynchronizationItem) -> bool {
    root.pending.iter().any(|pending| same(&pending.item, item))
        || root
            .actions
            .iter()
            .filter_map(|action| action.item.as_ref())
            .any(|known| same(known, item))
}

fn progress_row(title: &str, name: Option<&str>) -> gtk::Widget {
    let row = result_row(title, name);
    row.set_widget_name("problem-applying");
    let spinner = adw::Spinner::new();
    spinner.set_size_request(16, 16);
    row.add_prefix(&spinner);
    row.upcast()
}

fn ended_row(title: &str, name: Option<&str>) -> gtk::Widget {
    let row = result_row(title, name);
    row.set_widget_name("problem-ended");
    let icon = gtk::Image::from_icon_name("object-select-symbolic");
    icon.add_css_class("success");
    row.add_prefix(&icon);
    row.upcast()
}

fn result_row(title: &str, name: Option<&str>) -> adw::ActionRow {
    adw::ActionRow::builder()
        .use_markup(false)
        .title(title)
        .subtitle(name.unwrap_or_default())
        .build()
}

/// Puts `new` where `old` is. Groups can only append rows.
fn replace(old: &gtk::Widget, new: &gtk::Widget) {
    let Some(list) = old.parent().and_downcast::<gtk::ListBox>() else {
        return;
    };
    let position = old
        .downcast_ref::<gtk::ListBoxRow>()
        .map_or(-1, |row| row.index());
    list.remove(old);
    list.insert(new, position);
}

impl Board {
    pub(super) fn new(groups: [adw::PreferencesGroup; 4]) -> Self {
        Self {
            groups,
            shown: Vec::new(),
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.shown.is_empty()
    }

    /// Whether time alone still changes what the page shows.
    pub(super) fn settling(&self) -> bool {
        self.shown.iter().any(|row| {
            matches!(
                row.phase,
                Phase::Open { absent: 1.. } | Phase::Applying { .. } | Phase::Ended { .. }
            )
        })
    }

    /// Whether an answer was given that the page does not show yet.
    pub(super) fn awaits_answer(
        &self,
        answer: impl Fn(&SynchronizationItem) -> Option<bool>,
    ) -> bool {
        self.shown.iter().any(|row| {
            matches!(row.phase, Phase::Open { .. }) && answered(&row.subject, &answer).is_some()
        })
    }

    /// Applies a sample. `working` tells whether an item is still being worked on, or `None`
    /// without a sample of its folder. `answer` tells what the user chose about the deletion of an item.
    pub(super) fn update(
        &mut self,
        working: impl Fn(&SynchronizationItem) -> Option<bool>,
        entries: Vec<Entry<'_>>,
        answer: impl Fn(&SynchronizationItem) -> Option<bool>,
    ) {
        let mut kept = Vec::with_capacity(self.shown.len());
        for mut row in std::mem::take(&mut self.shown) {
            if self.follow(&mut row, &working, &entries, &answer) {
                kept.push(row);
            } else {
                self.groups[row.section as usize].remove(&row.widget);
            }
        }
        self.shown = kept;
        for entry in entries {
            let known = self.shown.iter().any(|row| {
                row.section == entry.section
                    && row.subject == entry.subject
                    && !matches!(row.phase, Phase::Ended { .. })
            });
            if known {
                continue;
            }
            let mut row = Shown {
                widget: (entry.build)(),
                section: entry.section,
                subject: entry.subject,
                name: entry.name,
                phase: Phase::Open { absent: 0 },
            };
            self.groups[row.section as usize].add(&row.widget);
            row.apply_answer(&answer);
            self.shown.push(row);
        }
        for (index, group) in self.groups.iter().enumerate() {
            group.set_visible(self.shown.iter().any(|row| row.section as usize == index));
        }
    }

    /// Advances one row; `false` once it has to leave the page.
    fn follow(
        &self,
        row: &mut Shown,
        working: &impl Fn(&SynchronizationItem) -> Option<bool>,
        entries: &[Entry<'_>],
        answer: &impl Fn(&SynchronizationItem) -> Option<bool>,
    ) -> bool {
        if let Phase::Ended { remaining } = &mut row.phase {
            *remaining = remaining.saturating_sub(1);
            return *remaining > 0;
        }
        let current = entries
            .iter()
            .find(|entry| entry.section == row.section && entry.subject == row.subject);
        if let Some(entry) = current {
            match (&mut row.phase, answered(&row.subject, answer)) {
                // The same deletion is asked about once more.
                (Phase::Applying { .. }, None) => {
                    let widget = (entry.build)();
                    replace(&row.widget, &widget);
                    row.widget = widget;
                    row.phase = Phase::Open { absent: 0 };
                }
                (Phase::Open { absent } | Phase::Applying { absent, .. }, _) => *absent = 0,
                (Phase::Ended { .. }, _) => {}
            }
            row.apply_answer(answer);
            return true;
        }
        let Subject::Item(item, kind) = &row.subject else {
            return false;
        };
        // Another problem of the item takes its place, and a dismissed notice is already hidden.
        let replaced = entries
            .iter()
            .any(|entry| matches!(&entry.subject, Subject::Item(known, _) if same(known, item)));
        if replaced
            || !row.widget.get_visible()
            || *kind == SynchronizationIssueKind::DeletionDeclined
        {
            return false;
        }
        // Without a sample of the folder nothing is known about its items.
        let Some(working) = working(item) else {
            return true;
        };
        // The deletion may be over before the answer was ever shown.
        row.apply_answer(answer);
        let (absent, title) = match &mut row.phase {
            Phase::Open { absent } => (absent, "Solved."),
            Phase::Applying {
                allow: true,
                absent,
            } => (absent, "Moved to trash"),
            Phase::Applying {
                allow: false,
                absent,
            } => (absent, "Item kept"),
            Phase::Ended { .. } => return true,
        };
        *absent = if working { 0 } else { *absent + 1 };
        if *absent >= ABSENT {
            row.show(ended_row(&gettext(title), row.name.as_deref()));
            row.phase = Phase::Ended { remaining: SHOWN };
        }
        true
    }
}

fn answered(
    subject: &Subject,
    answer: &impl Fn(&SynchronizationItem) -> Option<bool>,
) -> Option<bool> {
    match subject {
        Subject::Item(item, SynchronizationIssueKind::DeletionConfirmation) => answer(item),
        _ => None,
    }
}

impl Shown {
    fn show(&mut self, widget: gtk::Widget) {
        replace(&self.widget, &widget);
        self.widget = widget;
    }

    fn apply_answer(&mut self, answer: &impl Fn(&SynchronizationItem) -> Option<bool>) {
        let Some(allow) = answered(&self.subject, answer) else {
            return;
        };
        if matches!(self.phase, Phase::Applying { allow: known, .. } if known == allow) {
            return;
        }
        let title = if allow {
            gettext("Moving to trash…")
        } else {
            gettext("Keeping the item…")
        };
        self.show(progress_row(&title, self.name.as_deref()));
        self.phase = Phase::Applying { allow, absent: 0 };
    }
}

/// Runs `sample` periodically until `page` leaves the navigation.
pub(super) fn watch(page: &adw::NavigationPage, mut sample: impl AsyncFnMut() + 'static) {
    let page = page.downgrade();
    glib::spawn_future_local(async move {
        loop {
            glib::timeout_future(INTERVAL).await;
            if page.upgrade().is_none_or(|page| page.parent().is_none()) {
                break;
            }
            sample().await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn item(path: &str) -> SynchronizationItem {
        SynchronizationItem {
            item_id: None,
            remote_id: None,
            local_path: Some(path.into()),
            display_name: None,
        }
    }

    fn entry(path: &'static str, kind: SynchronizationIssueKind) -> Entry<'static> {
        Entry {
            section: Section::Attention,
            subject: Subject::Item(item(path), kind),
            name: Some(path.into()),
            build: Box::new(move || {
                let row = result_row("problem", Some(path));
                row.set_widget_name("problem-open");
                row.upcast()
            }),
        }
    }

    #[test]
    #[ignore = "Requires an isolated GTK display"]
    fn an_answered_deletion_shows_its_progress_and_result_before_leaving() {
        use SynchronizationIssueKind::{DeletionConfirmation, OperationFailed};
        adw::init().unwrap();
        let mut board = Board::new(std::array::from_fn(|_| adw::PreferencesGroup::new()));
        let answer = Cell::new(None);
        let names = |board: &Board| -> Vec<String> {
            let rows = board.shown.iter();
            rows.map(|row| row.widget.widget_name().into()).collect()
        };
        let mut sample = |entries: Vec<Entry<'_>>, working: Option<bool>| {
            board.update(
                |_| working,
                entries,
                |known| {
                    answer
                        .get()
                        .filter(|_| known.local_path == item("a").local_path)
                },
            );
            (names(&board), board.groups[0].get_visible())
        };
        let both = || {
            vec![
                entry("a", DeletionConfirmation),
                entry("b", OperationFailed),
            ]
        };
        let other = || vec![entry("b", OperationFailed)];
        assert_eq!(
            sample(both(), Some(false)).0,
            ["problem-open", "problem-open"]
        );
        answer.set(Some(true));
        assert_eq!(
            sample(both(), Some(true)).0,
            ["problem-applying", "problem-open"]
        );
        // Asked again, and answered again.
        answer.set(None);
        assert_eq!(
            sample(both(), Some(true)).0,
            ["problem-open", "problem-open"]
        );
        answer.set(Some(false));
        sample(both(), Some(true));
        // Neither remaining work nor a missing sample ends it.
        for working in [Some(true), None].into_iter().cycle().take(8) {
            assert_eq!(
                sample(other(), working).0,
                ["problem-applying", "problem-open"]
            );
        }
        for _ in 0..ABSENT {
            sample(other(), Some(false));
        }
        assert_eq!(
            sample(other(), Some(false)).0,
            ["problem-ended", "problem-open"]
        );
        for _ in 0..SHOWN {
            sample(other(), Some(false));
        }
        assert_eq!(
            sample(other(), Some(false)),
            (vec!["problem-open".into()], true)
        );
        // Another problem of the same item takes its place at once.
        let replaced = vec![entry("b", SynchronizationIssueKind::TrashRefused)];
        assert_eq!(sample(replaced, Some(false)).0, ["problem-open"]);
        for _ in 0..ABSENT + SHOWN {
            sample(Vec::new(), Some(false));
        }
        assert_eq!(sample(Vec::new(), Some(false)), (Vec::new(), false));
    }
}
