use std::sync::Arc;

use crate::Project;

const LONGEST: usize = 200;

/// A project with undo and redo.
///
/// Projects are small, so each step keeps a whole copy.
#[derive(Debug)]
pub struct History {
    current: Arc<Project>,
    past: Vec<Arc<Project>>,
    future: Vec<Arc<Project>>,
    /// Name of a change in progress, such as dragging a slider.
    ongoing: Option<&'static str>,
}

impl History {
    pub fn new(project: Project) -> Self {
        Self {
            current: Arc::new(project),
            past: vec![],
            future: vec![],
            ongoing: None,
        }
    }

    pub fn project(&self) -> &Arc<Project> {
        &self.current
    }

    /// Makes a change that can be undone.
    pub fn edit(&mut self, change: impl FnOnce(&mut Project)) {
        self.ongoing = None;
        self.apply(change, true);
    }

    /// Makes one of many small changes that are undone together. They belong
    /// together while `name` stays the same and [`Self::settle`] is not called.
    pub fn adjust(&mut self, name: &'static str, change: impl FnOnce(&mut Project)) {
        let is_first = self.ongoing != Some(name);
        if self.apply(change, is_first) {
            self.ongoing = Some(name);
        }
    }

    /// Ends a series of small changes.
    pub fn settle(&mut self) {
        self.ongoing = None;
    }

    fn apply(&mut self, change: impl FnOnce(&mut Project), is_new_step: bool) -> bool {
        let mut next = Project::clone(&self.current);
        change(&mut next);
        if next == *self.current {
            return false;
        }
        let before = std::mem::replace(&mut self.current, Arc::new(next));
        if is_new_step {
            self.past.push(before);
            if self.past.len() > LONGEST {
                self.past.remove(0);
            }
        }
        self.future.clear();
        true
    }

    pub fn can_undo(&self) -> bool {
        !self.past.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.future.is_empty()
    }

    pub fn undo(&mut self) {
        self.ongoing = None;
        if let Some(before) = self.past.pop() {
            self.future
                .push(std::mem::replace(&mut self.current, before));
        }
    }

    pub fn redo(&mut self) {
        self.ongoing = None;
        if let Some(after) = self.future.pop() {
            self.past.push(std::mem::replace(&mut self.current, after));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_changes_are_undone_together() {
        let mut h = History::new(Project::new(1920, 1080, 30));
        h.edit(|p| p.fps = 60);
        for width in [100, 200, 300] {
            h.adjust("width", |p| p.width = width);
        }
        h.settle();
        h.adjust("width", |p| p.width = 400);
        h.edit(|_| ());
        h.undo();
        assert_eq!(h.project().width, 300);
        h.undo();
        assert_eq!((h.project().width, h.project().fps), (1920, 60));
        h.undo();
        assert_eq!(h.project().fps, 30);
        assert!(!h.can_undo() && h.can_redo());
        h.redo();
        assert_eq!(h.project().fps, 60);
        h.edit(|p| p.fps = 24);
        assert!(!h.can_redo());
    }
}
