//! Bounded Undo/Redo history stack for equalizer edits.

const MAX_HISTORY: usize = 100;

#[derive(Debug, Clone)]
pub struct UndoRedoStack<T: Clone + PartialEq> {
    undo: Vec<T>,
    redo: Vec<T>,
    current: T,
}

impl<T: Clone + PartialEq> UndoRedoStack<T> {
    pub fn new(initial: T) -> Self {
        Self {
            undo: Vec::new(),
            redo: Vec::new(),
            current: initial,
        }
    }

    #[cfg(test)]
    pub fn current(&self) -> &T {
        &self.current
    }

    /// Pushes a new state if it differs from the current state.
    pub fn push(&mut self, next: T) {
        if next == self.current {
            return;
        }
        if self.undo.len() >= MAX_HISTORY {
            self.undo.remove(0);
        }
        let prev = std::mem::replace(&mut self.current, next);
        self.undo.push(prev);
        self.redo.clear();
    }

    /// Replaces the current state without adding an undo entry (e.g., syncing external daemon state).
    pub fn sync_external(&mut self, value: T) {
        self.current = value;
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo(&mut self) -> Option<T> {
        let prev = self.undo.pop()?;
        let cur = std::mem::replace(&mut self.current, prev);
        self.redo.push(cur);
        Some(self.current.clone())
    }

    pub fn redo(&mut self) -> Option<T> {
        let next = self.redo.pop()?;
        let cur = std::mem::replace(&mut self.current, next);
        self.undo.push(cur);
        Some(self.current.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undo_redo_roundtrip_and_clears_redo_on_branch() {
        let mut stack = UndoRedoStack::new(0);
        stack.push(1);
        stack.push(2);
        assert!(stack.can_undo());
        assert!(!stack.can_redo());

        assert_eq!(stack.undo(), Some(1));
        assert_eq!(stack.undo(), Some(0));
        assert_eq!(stack.undo(), None);

        assert_eq!(stack.redo(), Some(1));
        stack.push(42);
        assert!(!stack.can_redo());
        assert_eq!(*stack.current(), 42);
    }
}
