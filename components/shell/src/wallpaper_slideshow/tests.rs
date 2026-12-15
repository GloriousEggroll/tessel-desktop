use super::*;

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("tessel-slideshow-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("pictures")).unwrap();
    dir
}

fn names(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

/// `count` pictures after `state`.
fn walk(pictures: &[String], config: &SlideshowConfig, state: &mut State, count: usize) -> Vec<String> {
    (0..count).map(|_| {
        *state = next_place(pictures, config, state).unwrap();
        state.position.clone().unwrap()
    }).collect()
}

#[test]
fn settings_round_trip_and_are_read_leniently() {
    let dir = scratch("config");
    let path = dir.join("slideshow.json");
    assert_eq!(load(&path), SlideshowConfig::default());
    assert!(!SlideshowConfig::default().enabled, "off by default");
    let config = SlideshowConfig { enabled: true, source: Source::Pictures, folder: Some("/w".into()), pictures: names(&["/a.png", "/é.jpg"]), interval: 60, shuffle: true };
    save(&path, &config).unwrap();
    assert_eq!(load(&path), config);
    std::fs::write(&path, r#"{"enabled": "yes", "source": 3, "folder": "", "pictures": ["/a.png", 4, "/a.png", ""], "interval": 0, "shuffle": null}"#).unwrap();
    assert_eq!(load(&path), SlideshowConfig { pictures: names(&["/a.png"]), interval: MIN_INTERVAL, ..Default::default() });
    std::fs::write(&path, "not json").unwrap();
    assert_eq!(load(&path), SlideshowConfig::default());
    // Turning it off keeps the rest; a user without one gets no file.
    save(&path, &config).unwrap();
    turn_off(&path).unwrap();
    assert_eq!(load(&path), SlideshowConfig { enabled: false, ..config });
    turn_off(&dir.join("none.json")).unwrap();
    assert!(!dir.join("none.json").exists());
}

#[test]
fn in_order_it_goes_round_and_survives_changes_of_the_list() {
    let folder = SlideshowConfig::default();
    let mut state = State::default();
    let list = names(&["/w/a", "/w/b", "/w/c"]);
    assert_eq!(walk(&list, &folder, &mut state, 4), ["/w/a", "/w/b", "/w/c", "/w/a"]);
    // "/w/a" is deleted and "/w/aa" added: the new one is next.
    assert_eq!(walk(&names(&["/w/aa", "/w/b"]), &folder, &mut state, 3), ["/w/aa", "/w/b", "/w/aa"]);
    assert_eq!(next_place(&[], &folder, &state), None);
    // A chosen picture that is removed: the one that took its place.
    let chosen = SlideshowConfig { source: Source::Pictures, ..Default::default() };
    let mut state = State::default();
    assert_eq!(walk(&names(&["/z", "/y", "/x"]), &chosen, &mut state, 2), ["/z", "/y"]);
    assert_eq!(walk(&names(&["/z", "/x"]), &chosen, &mut state, 2), ["/x", "/z"]);
}

#[test]
fn shuffled_every_picture_comes_once_per_round_and_never_twice_in_a_row() {
    let config = SlideshowConfig { shuffle: true, ..Default::default() };
    let list: Vec<String> = (0..20).map(|i| format!("/w/{i:02}")).collect();
    let mut differs = false;
    for seed in 1..40 {
        let mut state = State { seed, ..Default::default() };
        let first = walk(&list, &config, &mut state, 20);
        let mut sorted = first.clone();
        sorted.sort();
        assert_eq!(sorted, list, "all of them, once");
        differs |= first != list;
        let second = walk(&list, &config, &mut state, 19);
        assert_ne!(first.last(), second.first());
        assert_ne!(first[..19], second[..], "another order");
    }
    assert!(differs);
    let two = names(&["/a", "/b"]);
    let mut state = State { seed: 7, ..Default::default() };
    let seen = walk(&two, &config, &mut state, 30);
    assert!(seen.windows(2).all(|w| w[0] != w[1]), "{seen:?}");
}

#[derive(Default)]
struct Screen(RefCell<Vec<String>>);

impl Target for Screen {
    fn show(&self, path: &str, _: Option<&gdk::Texture>) {
        // Like the desktop: nothing to do when it shows the picture already.
        let name = Path::new(path).file_name().unwrap().to_str().unwrap().to_owned();
        if self.0.borrow().last() != Some(&name) {
            self.0.borrow_mut().push(name);
        }
    }
}

struct Fixture {
    dir: PathBuf,
    now: Rc<Cell<i64>>,
    screen: Rc<Screen>,
}

impl Fixture {
    fn new(name: &str, pictures: &[&str]) -> Fixture {
        let fixture = Fixture { dir: scratch(name), now: Rc::new(Cell::new(1_800_000_000)), screen: Rc::default() };
        pictures.iter().for_each(|p| fixture.add(p));
        fixture.set(|c| {
            c.enabled = true;
            c.folder = Some(fixture.dir.join("pictures").to_str().unwrap().into());
            c.interval = 600;
        });
        fixture
    }
    fn add(&self, name: &str) {
        let path = self.dir.join("pictures").join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, if name.contains("bad") { "bad" } else { "good" }).unwrap();
    }
    fn set(&self, change: impl FnOnce(&mut SlideshowConfig)) {
        update(&self.dir.join("slideshow.json"), change).unwrap();
    }
    fn start(&self) -> Rc<Slideshow> {
        let now = self.now.clone();
        let loader: Loader = Arc::new(|path| match std::fs::read_to_string(path) {
            Ok(text) if text == "good" => Ok(None),
            Ok(_) => Err("bad".into()),
            Err(error) => Err(error.to_string()),
        });
        Slideshow::start_with(self.dir.join("slideshow.json"), self.dir.join("state.json"), self.screen.clone(), Rc::new(move || now.get()), loader, true)
    }
    fn pass(&self, show: &Rc<Slideshow>, seconds: i64) {
        self.now.set(self.now.get() + seconds);
        show.check();
    }
    fn seen(&self) -> Vec<String> {
        self.screen.0.borrow().clone()
    }
}

#[test]
fn changes_when_due_once_after_a_suspend_and_keeps_its_place_over_restarts() {
    let f = Fixture::new("schedule", &["a.png", "B.png", "sub/c.jpg", "clip.mp4", "anim.gif", "notes.txt"]);
    let show = f.start();
    assert_eq!(f.seen(), ["a.png"], "the first picture at once");
    assert_eq!(show.due.get(), Some(f.now.get() + 600));
    f.pass(&show, 599);
    assert_eq!(f.seen(), ["a.png"]);
    f.pass(&show, 1);
    assert_eq!(f.seen(), ["a.png", "B.png"]);
    // Hours of sleep: one change, and a whole interval until the next.
    f.pass(&show, 36_000);
    assert_eq!(f.seen(), ["a.png", "B.png", "c.jpg"]);
    assert_eq!(show.due.get(), Some(f.now.get() + 600));
    // A restart: the same picture, and the rest of its time.
    show.stop();
    f.now.set(f.now.get() + 200);
    let show = f.start();
    assert_eq!(f.seen().len(), 3);
    assert_eq!(show.due.get(), Some(f.now.get() + 400));
    // A file added meanwhile takes its turn; the clips do not.
    f.add("a2.png");
    f.pass(&show, 400);
    f.pass(&show, 600);
    assert_eq!(f.seen()[3..], ["a.png", "a2.png"]);
    // The clock is set back a year: an interval from now at most.
    f.pass(&show, -31_536_000);
    assert_eq!(f.seen().len(), 5);
    assert_eq!(show.due.get(), Some(f.now.get() + 600));
    // Next Wallpaper: now, and the interval starts again.
    f.now.set(f.now.get() + 300);
    show.next();
    assert_eq!(f.seen()[5..], ["B.png"]);
    assert_eq!(show.due.get(), Some(f.now.get() + 600));
}

#[test]
fn unreadable_and_missing_pictures_keep_the_wallpaper_without_spinning() {
    let f = Fixture::new("bad", &["a.png", "bad1.png", "bad2.png", "z.png"]);
    let show = f.start();
    f.pass(&show, 600);
    assert_eq!(f.seen(), ["a.png", "z.png"], "the bad ones are skipped");
    // The folder disappears: nothing changes, and it looks again later.
    std::fs::rename(f.dir.join("pictures"), f.dir.join("away")).unwrap();
    f.pass(&show, 600);
    assert_eq!(f.seen().len(), 2);
    assert_eq!(show.due.get(), Some(f.now.get() + RETRY));
    show.check();
    assert_eq!(show.due.get(), Some(f.now.get() + RETRY), "no second try before that");
    std::fs::rename(f.dir.join("away"), f.dir.join("pictures")).unwrap();
    f.pass(&show, RETRY);
    assert_eq!(f.seen(), ["a.png", "z.png", "a.png"]);
    // More bad pictures than one change tries: the next try goes on after them.
    let f = Fixture::new("many-bad", &[]);
    (0..MAX_TRIES + 2).for_each(|i| f.add(&format!("bad{i:02}.png")));
    f.add("z.png");
    let show = f.start();
    assert!(f.seen().is_empty());
    f.pass(&show, RETRY);
    assert_eq!(f.seen(), ["z.png"]);
}

#[test]
fn a_choice_by_hand_ends_it_and_settings_are_followed() {
    let f = Fixture::new("end", &["a.png", "b.png"]);
    let show = f.start();
    show.end();
    assert!(!show.enabled() && show.shown().is_none() && show.due.get().is_none());
    assert!(!load(&f.dir.join("slideshow.json")).enabled);
    f.pass(&show, 6000);
    show.next();
    assert_eq!(f.seen(), ["a.png"]);
    // On again: the next picture at once.
    f.set(|c| c.enabled = true);
    show.reload();
    assert_eq!(f.seen(), ["a.png", "b.png"]);
    // Another interval or order keeps the picture.
    f.set(|c| (c.interval, c.shuffle) = (60, true));
    show.reload();
    assert_eq!(f.seen().len(), 2);
    assert_eq!(show.due.get(), Some(f.now.get() + 60));
    // Chosen pictures without the one shown: one of them at once; adding
    // more does not change the picture.
    let picture = |name: &str| f.dir.join("pictures").join(name).to_str().unwrap().to_owned();
    f.set(|c| (c.source, c.pictures, c.shuffle) = (Source::Pictures, vec![picture("a.png")], false));
    show.reload();
    assert_eq!(f.seen()[2..], ["a.png"]);
    f.set(|c| c.pictures.push(picture("b.png")));
    show.reload();
    assert_eq!(f.seen().len(), 3);
    f.pass(&show, 60);
    assert_eq!(f.seen()[3..], ["b.png"]);
}

#[test]
fn off_does_nothing() {
    let f = Fixture::new("off", &["a.png"]);
    f.set(|c| c.enabled = false);
    let show = f.start();
    f.pass(&show, 100_000);
    show.next();
    assert!(f.seen().is_empty() && show.due.get().is_none());
    assert!(!f.dir.join("state.json").exists());
}
