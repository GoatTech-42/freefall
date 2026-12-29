//! Giving the front back: Freefall's own window has the keyboard after a
//! request or an approval, and the user's app must have it again before
//! anything is typed or clicked. The choice of the window is here, tested on
//! any OS; the calls are in `win::front`.

use crate::winlist::RawWindow;

/// The window right behind this process's own ones: the topmost one of another
/// program that a person could have in front. `windows` is topmost first.
pub fn behind(windows: &[RawWindow], me: u32) -> Option<isize> {
    windows
        .iter()
        .find(|w| {
            let [left, top, right, bottom] = w.bounds;
            w.pid != me && w.visible && !w.cloaked && !w.iconic && !w.tool && right > left && bottom > top
        })
        .map(|w| w.hwnd)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(hwnd: isize, pid: u32) -> RawWindow {
        RawWindow {
            hwnd,
            pid,
            visible: true,
            bounds: [0, 0, 800, 600],
            ..Default::default()
        }
    }

    #[test]
    fn the_app_right_behind_freefall_gets_the_front_back() {
        let me = 7;
        let hidden = RawWindow {
            visible: false,
            ..window(2, 20)
        };
        let minimized = RawWindow {
            iconic: true,
            ..window(3, 30)
        };
        let elsewhere = RawWindow {
            cloaked: true,
            ..window(4, 40)
        };
        let palette = RawWindow {
            tool: true,
            ..window(5, 50)
        };
        let nothing = RawWindow {
            bounds: [0; 4],
            ..window(6, 60)
        };
        let list = [
            window(1, me),
            hidden,
            minimized,
            elsewhere,
            palette,
            nothing,
            window(8, 80),
            window(9, 90),
        ];
        assert_eq!(behind(&list, me), Some(8));
        assert_eq!(behind(&list[..6], me), None, "never one of Freefall's own");
    }
}
