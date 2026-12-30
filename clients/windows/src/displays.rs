//! Which monitor has which number, pure. The number a run shares ("display
//! 2") must keep meaning the same screen: plugging a monitor in or out, or
//! moving one in Settings, must never make a run show another screen than the
//! one the user said yes to. The real reads are in `win::displays`.

/// One connected monitor, as Windows lists it now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    /// HMONITOR as a number. Windows may give the same screen a new one.
    pub handle: isize,
    /// The adapter output it hangs on, such as `\\.\DISPLAY1`.
    pub device: String,
    pub primary: bool,
    /// `[left, top, right, bottom]`, physical pixels.
    pub rect: [i32; 4],
}

#[derive(Debug, Clone)]
struct Numbered {
    id: u32,
    found: Found,
    /// The screen itself and the port it is on, None when unknown.
    screen: Option<String>,
    connected: bool,
}

/// The monitors by their number: the primary was 1 at the start, then left to
/// right. A number belongs to one screen for the whole run.
#[derive(Debug, Default)]
pub struct Displays(Vec<Numbered>);

impl Displays {
    /// Take in a new list, and answer the numbers whose open capture is of no
    /// use any more. `found` is None when Windows could not list them all:
    /// nothing changes then, for half a list would look like unplugged
    /// screens. An empty list means that none is connected. `screen` names
    /// the screen on an adapter output.
    pub fn update(&mut self, found: Option<Vec<Found>>, screen: &dyn Fn(&str) -> Option<String>) -> Vec<u32> {
        let Some(mut found) = found else {
            return Vec::new();
        };
        found.sort_by_key(|f| (!f.primary, f.rect[0], f.rect[1]));
        let mut stale = Vec::new();
        let mut seen = Vec::new();
        for f in found {
            // Another screen on the same output can get the same handle: only
            // the name of the screen itself tells them apart.
            let screen = screen(&f.device);
            let same = |n: &&mut Numbered| {
                (n.found.handle, &n.found.device, &n.screen) == (f.handle, &f.device, &screen) && n.connected
            };
            if let Some(n) = self.0.iter_mut().find(same) {
                if n.found.rect != f.rect {
                    stale.push(n.id);
                }
                n.found = f;
                seen.push(n.id);
                continue;
            }
            // The same screen on the same port gets its number back.
            let back = |n: &&mut Numbered| screen.is_some() && n.screen == screen && !seen.contains(&n.id);
            let id = if let Some(n) = self.0.iter_mut().find(back) {
                (n.found, n.connected) = (f, true);
                stale.push(n.id);
                n.id
            } else {
                let id = self.0.len() as u32 + 1;
                self.0.push(Numbered {
                    id,
                    found: f,
                    screen,
                    connected: true,
                });
                id
            };
            seen.push(id);
        }
        for n in &mut self.0 {
            if n.connected && !seen.contains(&n.id) {
                n.connected = false;
                stale.push(n.id);
            }
        }
        stale
    }

    /// The monitor with this number, while it is connected.
    pub fn get(&self, id: u32) -> Option<&Found> {
        self.0.iter().find(|n| n.id == id && n.connected).map(|n| &n.found)
    }

    /// The connected monitors with their numbers.
    pub fn connected(&self) -> impl Iterator<Item = (u32, &Found)> {
        self.0.iter().filter(|n| n.connected).map(|n| (n.id, &n.found))
    }

    /// The screen behind a number, as `update` was told.
    pub fn screen(&self, id: u32) -> Option<&str> {
        self.0.iter().find(|n| n.id == id)?.screen.as_deref()
    }
}

/// `[x, y, w, h]` of a monitor in global points (physical pixels here).
pub fn bounds(rect: [i32; 4]) -> [f64; 4] {
    [rect[0], rect[1], rect[2] - rect[0], rect[3] - rect[1]].map(f64::from)
}

/// One display to choose from.
#[derive(Debug, Clone, PartialEq)]
pub struct Display {
    /// What `--display` takes, as long as no screen comes or goes.
    pub id: u32,
    /// The name on the monitor's label, such as "DELL U2720Q"; "Display 2"
    /// when Windows knows none.
    pub name: String,
    pub primary: bool,
    /// `[x, y, w, h]`, physical pixels.
    pub bounds: [f64; 4],
    /// The same for this screen on this port every time: what to remember.
    pub key: String,
}

impl Display {
    pub fn new(id: u32, found: &Found, name: Option<String>, screen: Option<&str>) -> Display {
        Display {
            id,
            name: name
                .map(|n| n.trim().to_string())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| format!("Display {id}")),
            primary: found.primary,
            bounds: bounds(found.rect),
            key: screen.unwrap_or(&found.device).to_string(),
        }
    }

    /// One line of `--list-displays`.
    pub fn line(&self) -> String {
        let [x, y, w, h] = self.bounds;
        let main = if self.primary { ", main display" } else { "" };
        format!("{}: {} ({w} x {h} at {x}, {y}{main})", self.id, self.name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(handle: isize, output: u32, left: i32) -> Found {
        Found {
            handle,
            device: format!(r"\\.\DISPLAY{output}"),
            primary: left == 0,
            rect: [left, 0, left + 100, 100],
        }
    }

    /// Output 1 has the laptop's screen, 2 a Dell, 3 a TV.
    fn screen(device: &str) -> Option<String> {
        match device.chars().last()? {
            '1' => Some("laptop".into()),
            '2' => Some("dell".into()),
            '3' => Some("tv".into()),
            _ => None,
        }
    }

    fn ids(d: &Displays) -> Vec<(u32, isize)> {
        d.connected().map(|(id, f)| (id, f.handle)).collect()
    }

    #[test]
    fn the_primary_is_1_and_then_from_left_to_right() {
        let mut d = Displays::default();
        d.update(Some(vec![m(30, 3, 200), m(20, 2, -100), m(10, 1, 0)]), &screen);
        assert_eq!(ids(&d), [(1, 10), (2, 20), (3, 30)]);
        assert_eq!(bounds(d.get(2).unwrap().rect), [-100.0, 0.0, 100.0, 100.0]);
        assert_eq!((d.get(0), d.get(4)), (None, None));
    }

    #[test]
    fn unplugging_one_never_renumbers_the_others() {
        let mut d = Displays::default();
        d.update(Some(vec![m(10, 1, 0), m(20, 2, 100), m(30, 3, 200)]), &screen);
        // By place in the list, display 2 would now be the TV.
        assert_eq!(d.update(Some(vec![m(10, 1, 0), m(30, 3, 100)]), &screen), [3, 2]);
        assert_eq!(ids(&d), [(1, 10), (3, 30)]);
        assert_eq!(d.get(2), None);
        // Plugged in again, with a new handle: its old number, and a new
        // capture. Not the number of whatever is on that output now.
        assert_eq!(
            d.update(Some(vec![m(10, 1, 0), m(30, 3, 100), m(21, 2, 200)]), &screen),
            [2]
        );
        assert_eq!(ids(&d), [(1, 10), (2, 21), (3, 30)]);
        let other = |d: &str| {
            if d.ends_with('2') {
                Some("projector".to_string())
            } else {
                screen(d)
            }
        };
        d.update(Some(vec![m(10, 1, 0)]), &screen);
        d.update(Some(vec![m(10, 1, 0), m(22, 2, 100)]), &other);
        assert_eq!(ids(&d), [(1, 10), (4, 22)], "another screen on the same output is new");
    }

    #[test]
    fn a_screen_put_on_the_left_or_made_primary_keeps_its_number() {
        let mut d = Displays::default();
        d.update(Some(vec![m(10, 1, 0), m(20, 2, 100)]), &screen);
        let dell_first = [m(20, 2, 0), m(10, 1, 100)];
        assert_eq!(
            d.update(Some(dell_first.to_vec()), &screen),
            [2, 1],
            "both captures start again"
        );
        assert_eq!(ids(&d), [(1, 10), (2, 20)]);
        assert!(
            d.update(Some(dell_first.to_vec()), &screen).is_empty(),
            "nothing moved since"
        );
    }

    #[test]
    fn a_failed_list_changes_nothing_and_an_empty_one_means_no_display() {
        let mut d = Displays::default();
        let both = || Some(vec![m(10, 1, 0), m(20, 2, 100)]);
        d.update(both(), &screen);
        assert!(d.update(None, &screen).is_empty());
        assert_eq!(ids(&d), [(1, 10), (2, 20)]);
        assert_eq!(d.update(Some(vec![]), &screen), [1, 2]);
        assert_eq!((ids(&d).len(), d.get(1)), (0, None));
        // Back again, with their numbers.
        d.update(both(), &screen);
        assert_eq!(ids(&d), [(1, 10), (2, 20)]);
    }

    #[test]
    fn another_screen_with_the_same_handle_is_another_display() {
        let mut d = Displays::default();
        let both = || Some(vec![m(10, 1, 0), m(20, 2, 100)]);
        d.update(both(), &screen);
        let swapped = |device: &str| {
            if device.ends_with('2') {
                Some("projector".to_string())
            } else {
                screen(device)
            }
        };
        assert_eq!(d.update(both(), &swapped), [2]);
        assert_eq!((d.get(2), ids(&d)), (None, vec![(1, 10), (3, 20)]));
        // The first one is back: its own number.
        d.update(both(), &screen);
        assert_eq!(ids(&d), [(1, 10), (2, 20)]);
    }

    #[test]
    fn a_screen_without_a_name_is_never_taken_for_another() {
        let none = |_: &str| None;
        let mut d = Displays::default();
        d.update(Some(vec![m(10, 1, 0), m(20, 2, 100)]), &none);
        d.update(Some(vec![m(10, 1, 0)]), &none);
        d.update(Some(vec![m(10, 1, 0), m(21, 2, 100)]), &none);
        assert_eq!(ids(&d), [(1, 10), (3, 21)]);
        let shown = Display::new(3, d.get(3).unwrap(), None, d.screen(3));
        assert_eq!(
            (shown.name.as_str(), shown.key.as_str()),
            ("Display 3", r"\\.\DISPLAY2")
        );
        assert_eq!(shown.line(), "3: Display 3 (100 x 100 at 100, 0)");
        let named = Display::new(1, d.get(1).unwrap(), Some("DELL U2720Q ".into()), Some("dell"));
        assert_eq!(named.line(), "1: DELL U2720Q (100 x 100 at 0, 0, main display)");
    }
}
