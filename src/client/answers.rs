//! What the user answered about deletions in this window.
//!
//! The Engine takes an answer at once and applies it later. Until then the item is still listed
//! as waiting, so the interface remembers the answer to show it. A new question about the same
//! item ends the earlier answer.
use drivesync_engine::{AccountId, DeletionRequest};
use std::{cell::RefCell, collections::BTreeMap, path::Path, path::PathBuf, rc::Rc};

#[derive(Clone, Default)]
pub(super) struct Answers(Rc<RefCell<BTreeMap<(AccountId, PathBuf), bool>>>);

impl Answers {
    pub(super) fn record(&self, account: &AccountId, batch: &[DeletionRequest], allow: bool) {
        self.0.borrow_mut().extend(
            batch
                .iter()
                .map(|entry| ((account.clone(), entry.path.clone()), allow)),
        );
    }

    pub(super) fn forget(&self, account: &AccountId, batch: &[DeletionRequest]) {
        let mut answers = self.0.borrow_mut();
        for entry in batch {
            answers.remove(&(account.clone(), entry.path.clone()));
        }
    }

    pub(super) fn get(&self, account: &AccountId, path: &Path) -> Option<bool> {
        let answers = self.0.borrow();
        answers.get(&(account.clone(), path.to_owned())).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_question_ends_the_earlier_answer() {
        let account = AccountId("account".into());
        let request = |path: &str| DeletionRequest {
            id: path.into(),
            path: path.into(),
            target: drivesync_engine::DeletionTarget::Remote,
            display_name: path.into(),
            is_directory: false,
        };
        let answers = Answers::default();
        answers.record(&account, &[request("a"), request("b")], true);
        answers.record(&account, &[request("b")], false);
        assert_eq!(answers.get(&account, Path::new("a")), Some(true));
        assert_eq!(answers.get(&account, Path::new("b")), Some(false));
        assert_eq!(
            answers.get(&AccountId("other".into()), Path::new("a")),
            None
        );
        answers.forget(&account, &[request("a")]);
        assert_eq!(answers.get(&account, Path::new("a")), None);
    }
}
