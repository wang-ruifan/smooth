//! 统一决定是否由 Smooth 显示通知横幅。
use crate::config::Config;

pub fn hide(cfg: &Config, denied: bool, trial: bool, hands_off: bool) -> bool {
    cfg.hides_banners() && !denied && !trial && !hands_off
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takeover_applies_to_every_banner_while_notifications_are_available() {
        let mut cfg = Config::default();
        assert!(hide(&cfg, false, false, false));
        assert!(!hide(&cfg, true, false, false));
        cfg.alerts.only_ours = false;
        assert!(!hide(&cfg, false, false, false));
    }
}
