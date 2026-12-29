//! Minimal single-line text field (drawn by us, so it composes with the
//! glass layers; native EDIT children would poke through them).

#[derive(Default, Clone)]
pub struct Field {
    pub chars: Vec<char>,
    pub caret: usize,
    pub all: bool,
}

impl Field {
    pub fn set(&mut self, s: &str) {
        self.chars = s.chars().filter(|c| !c.is_control()).take(200).collect();
        self.caret = self.chars.len();
        self.all = false;
    }
    pub fn text(&self) -> String {
        self.chars.iter().collect()
    }
    fn drop_selection(&mut self) {
        if self.all {
            self.chars.clear();
            self.caret = 0;
            self.all = false;
        }
    }
    pub fn insert(&mut self, s: &str) {
        self.drop_selection();
        for c in s.chars().filter(|c| !c.is_control()) {
            if self.chars.len() >= 200 {
                break;
            }
            self.chars.insert(self.caret, c);
            self.caret += 1;
        }
    }
    pub fn backspace(&mut self) {
        if self.all {
            self.drop_selection();
        } else if self.caret > 0 {
            self.caret -= 1;
            self.chars.remove(self.caret);
        }
    }
    pub fn delete(&mut self) {
        if self.all {
            self.drop_selection();
        } else if self.caret < self.chars.len() {
            self.chars.remove(self.caret);
        }
    }
    pub fn move_to(&mut self, pos: usize) {
        self.caret = pos.min(self.chars.len());
        self.all = false;
    }
}
