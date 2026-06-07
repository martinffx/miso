pub mod badge;
pub mod button;
pub mod panel;
pub mod spinner;

pub use badge::Badge;
pub use button::Button;
pub use panel::Panel;
pub use spinner::Spinner;

#[cfg(test)]
pub fn init_test_theme() {
    use crate::ui::theme::{default_theme, init_theme};
    let _ = init_theme(default_theme());
}
