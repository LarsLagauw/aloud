//! What happens when: shortcuts, menus, reading along and stopping.

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::thread;
use std::time::Instant;

use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_foundation::*;
use objc2_service_management::{SMAppService, SMAppServiceStatus};

use aloud::kokoro::SAMPLE_RATE;
use aloud::script::{Sentence, sentences};
use aloud::speech::{Speaker, Speech};

use crate::audio::Player;
use crate::hotkey::{Hotkey, Shortcut};
use crate::panel::Panel;
use crate::selection;

const PACES: [f32; 8] = [0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0];
/// Speech is made this far ahead of what is heard, in seconds.
const AHEAD: usize = 45;

/// A sentence that has been made.
struct Take {
    start: usize,
    end: usize,
    /// For each word the byte it ends at, and the sample it starts at.
    words: Vec<(usize, usize)>,
}

struct Reading {
    id: u64,
    sentences: Vec<Sentence>,
    takes: Vec<Option<Take>>,
    /// The sentence to make next, and whether that was already asked for.
    next: usize,
    asked: bool,
    current: usize,
    paused: bool,
}

struct Job {
    reading: u64,
    index: usize,
    text: String,
    voice: String,
}

pub struct State {
    panel: Panel,
    player: Player,
    menu_item: Retained<NSStatusItem>,
    jobs: Sender<Job>,
    /// The reading that counts; work for older ones is dropped.
    newest: Arc<AtomicU64>,
    reading: Option<Reading>,
    timer: Option<Retained<NSTimer>>,
    hotkey: Option<Hotkey>,
    shortcut: Shortcut,
    recorder: Option<Retained<AnyObject>>,
    voice: String,
    voices: Vec<String>,
    pace: f32,
    models_ready: bool,
    /// When to put a message away, if one is showing.
    message_until: Option<Instant>,
    last_text: String,
}

define_class!(
    // Safety: NSObject has no subclassing requirements, and `Drop` is not implemented.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "AloudController"]
    #[ivars = RefCell<Option<State>>]
    pub struct Controller;

    unsafe impl NSObjectProtocol for Controller {}

    unsafe impl NSApplicationDelegate for Controller {
        #[unsafe(method(applicationDidFinishLaunching:))]
        fn launched(&self, _: &NSNotification) {
            self.start();
        }

        // Opening the app again, when it already runs, shows that it does.
        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn reopened(&self, _: &NSApplication, _: bool) -> bool {
            self.with(|s| if s.reading.is_none() && s.models_ready { s.introduce() });
            false
        }
    }

    unsafe impl NSMenuDelegate for Controller {
        #[unsafe(method(menuNeedsUpdate:))]
        fn menu_needs_update(&self, menu: &NSMenu) {
            self.fill_menu(menu);
        }
    }

    impl Controller {
        #[unsafe(method(playPause:))]
        fn play_pause(&self, _: Option<&AnyObject>) {
            self.with(State::play_pause);
        }

        #[unsafe(method(back:))]
        fn back(&self, _: Option<&AnyObject>) {
            self.with(|s| s.step(-1));
        }

        #[unsafe(method(forward:))]
        fn forward(&self, _: Option<&AnyObject>) {
            self.with(|s| s.step(1));
        }

        #[unsafe(method(close:))]
        fn close(&self, _: Option<&AnyObject>) {
            self.with(State::stop);
        }

        #[unsafe(method(tick:))]
        fn tick(&self, _: &NSTimer) {
            self.with(State::tick);
        }

        #[unsafe(method(readSelection:))]
        fn read_selection(&self, _: Option<&AnyObject>) {
            self.selection_wanted(false);
        }

        #[unsafe(method(readClipboard:))]
        fn read_clipboard(&self, _: Option<&AnyObject>) {
            let text = selection::clipboard().unwrap_or_default();
            self.with(|s| if !s.read(&text) { s.tell("There is no text on the clipboard.", 3.0) });
        }

        /// The Services menu, on a right-click in any app.
        #[unsafe(method(readAloud:userData:error:))]
        fn read_service(&self, board: &NSPasteboard, _: Option<&NSString>, _: *mut *mut NSString) {
            let text = board.stringForType(unsafe { NSPasteboardTypeString }).map(|t| t.to_string()).unwrap_or_default();
            self.with(|s| if !s.read(&text) { s.tell("There is nothing to read in that selection.", 3.0) });
        }

        #[unsafe(method(showVoices:))]
        fn show_voices(&self, button: &NSView) {
            pop_up(Some(self.voice_menu()), button);
        }

        #[unsafe(method(showPaces:))]
        fn show_paces(&self, button: &NSView) {
            pop_up(Some(self.pace_menu()), button);
        }

        #[unsafe(method(pickVoice:))]
        fn pick_voice(&self, item: &NSMenuItem) {
            let voice = item.representedObject().and_then(|o| o.downcast::<NSString>().ok()).map(|v| v.to_string());
            self.with(|s| if let Some(voice) = voice { s.use_voice(voice) });
        }

        #[unsafe(method(pickPace:))]
        fn pick_pace(&self, item: &NSMenuItem) {
            self.with(|s| s.use_pace(item.tag() as f32 / 100.0));
        }

        #[unsafe(method(changeShortcut:))]
        fn change_shortcut(&self, _: Option<&AnyObject>) {
            self.record_shortcut();
        }

        #[unsafe(method(toggleLogin:))]
        fn toggle_login(&self, _: Option<&AnyObject>) {
            let service = unsafe { SMAppService::mainAppService() };
            let changed = unsafe {
                if service.status() == SMAppServiceStatus::Enabled {
                    service.unregisterAndReturnError()
                } else {
                    service.registerAndReturnError()
                }
            };
            if let Err(error) = changed {
                self.with(|s| s.tell(&error.localizedDescription().to_string(), 6.0));
            }
        }
    }
);

thread_local! {
    static CONTROLLER: RefCell<Option<Retained<Controller>>> = const { RefCell::new(None) };
}

/// Runs `work` with the controller, from any thread, on the main one.
fn on_main(work: impl FnOnce(&Controller) + Send + 'static) {
    DispatchQueue::main().exec_async(move || {
        let controller = CONTROLLER.with(|c| c.borrow().clone());
        if let Some(controller) = controller {
            work(&controller);
        }
    });
}

/// The same, and waits for the answer. Only for other threads.
pub fn on_main_wait<T: Send + 'static>(work: impl FnOnce(&mut State) -> T + Send + 'static) -> Option<T> {
    let (answer, inbox) = channel();
    on_main(move |c| {
        let _ = answer.send(c.with(work));
    });
    inbox.recv().ok().flatten()
}

pub fn run(mtm: MainThreadMarker) {
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let controller: Retained<Controller> =
        unsafe { msg_send![super(Controller::alloc(mtm).set_ivars(RefCell::new(None))), init] };
    app.setDelegate(Some(ProtocolObject::from_ref(&*controller)));
    CONTROLLER.with(|c| *c.borrow_mut() = Some(controller));
    app.run();
}

/// The models sit inside the app; `ALOUD_MODELS` points elsewhere during development.
pub fn models_folder() -> PathBuf {
    std::env::var_os("ALOUD_MODELS").map(PathBuf::from).unwrap_or_else(|| {
        let resources = NSBundle::mainBundle().resourcePath().map(|p| p.to_string()).unwrap_or_default();
        PathBuf::from(resources).join("Models")
    })
}

impl Controller {
    /// Every change goes through here. AppKit can call back in while a menu is
    /// open; such a call finds the state in use and is skipped.
    pub fn with<T>(&self, work: impl FnOnce(&mut State) -> T) -> Option<T> {
        self.ivars().try_borrow_mut().ok()?.as_mut().map(work)
    }

    fn start(&self) {
        let mtm = self.mtm();
        let settings = NSUserDefaults::standardUserDefaults();
        let folder = models_folder();
        let voices = find_voices(&folder);
        let voice = settings.stringForKey(ns_string!("Voice")).map(|v| v.to_string());
        let voice = voice.filter(|v| voices.contains(v)).unwrap_or_else(|| "af_heart".into());
        let pace = settings.floatForKey(ns_string!("Pace"));
        let pace = if PACES.contains(&pace) { pace } else { 1.0 };
        let shortcut = match settings.integerForKey(ns_string!("Shortcut")) {
            0 => Shortcut::standard(),
            number => Shortcut::from_number(number as i64),
        };

        let menu_item = NSStatusBar::systemStatusBar().statusItemWithLength(NSVariableStatusItemLength);
        let menu = NSMenu::new(mtm);
        menu.setDelegate(Some(ProtocolObject::from_ref(self)));
        menu.setAutoenablesItems(false);
        menu_item.setMenu(Some(&menu));

        let newest = Arc::new(AtomicU64::new(0));
        let panel = Panel::new(mtm, self);
        let player = Player::new();
        player.set_pace(pace);
        if std::env::var_os("ALOUD_MUTE").is_some() {
            player.mute();
        }
        let state = State {
            panel,
            player,
            menu_item,
            jobs: start_speaking_thread(folder, newest.clone()),
            newest,
            reading: None,
            timer: None,
            hotkey: Hotkey::register(shortcut),
            shortcut,
            recorder: None,
            voice,
            voices,
            pace,
            models_ready: false,
            message_until: None,
            last_text: String::new(),
        };
        state.show_choices();
        state.show_icon();
        if !settings.boolForKey(ns_string!("Prepared")) {
            state.panel.message("Getting the voice ready for this Mac. That happens once and can take a minute or two.");
            state.panel.show();
        }
        *self.ivars().borrow_mut() = Some(state);

        Hotkey::listen(|| {
            let controller = CONTROLLER.with(|c| c.borrow().clone());
            controller.inspect(|c| c.selection_wanted(true));
        });
        unsafe { NSApplication::sharedApplication(mtm).setServicesProvider(Some(self)) };
    }

    /// Reads the selection. The shortcut also pauses and resumes: that is what
    /// it does while the same text, or none, is selected.
    fn selection_wanted(&self, toggles: bool) {
        if self.with(|s| s.recorder.is_some()) == Some(true) {
            return;
        }
        if !selection::allowed(false) {
            let pausing = self.with(|s| {
                let pausing = toggles && s.reading.is_some();
                if pausing {
                    s.play_pause();
                } else {
                    s.tell("To read what you select, Aloud needs your permission under Accessibility. Then press the shortcut again.", 20.0);
                }
                pausing
            });
            if pausing == Some(false) {
                selection::allowed(true);
            }
            return;
        }
        // Looking for a selection can take a moment; pausing should not.
        let just_paused = toggles
            && self.with(|s| {
                let playing = s.reading.as_ref().is_some_and(|r| !r.paused);
                if playing {
                    s.play_pause();
                }
                playing
            }) == Some(true);
        thread::spawn(move || {
            let text = selection::read();
            on_main(move |c| {
                c.with(|s| match text {
                    Some(text) if !(toggles && s.reading.is_some() && text == s.last_text) => {
                        if !s.read(&text) {
                            s.tell("There is nothing to read in that selection.", 3.0);
                        }
                    }
                    _ if just_paused => {}
                    _ if toggles && s.reading.is_some() => s.play_pause(),
                    _ => s.tell(&format!("Nothing is selected. Select some text, then press {}.", s.shortcut), 4.0),
                });
            });
        });
    }

    fn fill_menu(&self, menu: &NSMenu) {
        let Some((shortcut, voice, pace)) = self.with(|s| (s.shortcut.to_string(), nice_name(&s.voice), s.pace)) else { return };
        menu.removeAllItems();
        self.add(menu, &format!("Read Selection  {shortcut}"), Some(sel!(readSelection:)));
        self.add(menu, "Read Clipboard", Some(sel!(readClipboard:)));
        menu.addItem(&NSMenuItem::separatorItem(self.mtm()));
        self.add(menu, &format!("Voice: {voice}"), None).setSubmenu(Some(&self.voice_menu()));
        self.add(menu, &format!("Speed: {}", pace_name(pace)), None).setSubmenu(Some(&self.pace_menu()));
        menu.addItem(&NSMenuItem::separatorItem(self.mtm()));
        self.add(menu, "Change Shortcut…", Some(sel!(changeShortcut:)));
        let login = self.add(menu, "Open at Login", Some(sel!(toggleLogin:)));
        check(&login, unsafe { SMAppService::mainAppService().status() } == SMAppServiceStatus::Enabled);
        menu.addItem(&NSMenuItem::separatorItem(self.mtm()));
        let quit = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(NSMenuItem::alloc(self.mtm()), ns_string!("Quit Aloud"), Some(sel!(terminate:)), ns_string!("q"))
        };
        menu.addItem(&quit);
    }

    fn add(&self, menu: &NSMenu, title: &str, action: Option<Sel>) -> Retained<NSMenuItem> {
        let item = unsafe {
            NSMenuItem::initWithTitle_action_keyEquivalent(NSMenuItem::alloc(self.mtm()), &NSString::from_str(title), action, ns_string!(""))
        };
        unsafe { item.setTarget(Some(self)) };
        menu.addItem(&item);
        item
    }

    fn voice_menu(&self) -> Retained<NSMenu> {
        let menu = NSMenu::new(self.mtm());
        let Some((voices, now)) = self.with(|s| (s.voices.clone(), s.voice.clone())) else { return menu };
        for (prefix, title) in [("af", "American Women"), ("am", "American Men"), ("bf", "British Women"), ("bm", "British Men")] {
            menu.addItem(&NSMenuItem::sectionHeaderWithTitle(&NSString::from_str(title), self.mtm()));
            for voice in voices.iter().filter(|v| v.starts_with(prefix)) {
                let item = self.add(&menu, &nice_name(voice), Some(sel!(pickVoice:)));
                unsafe { item.setRepresentedObject(Some(&NSString::from_str(voice))) };
                check(&item, *voice == now);
            }
        }
        menu
    }

    fn pace_menu(&self) -> Retained<NSMenu> {
        let menu = NSMenu::new(self.mtm());
        let now = self.with(|s| s.pace);
        for pace in PACES {
            let item = self.add(&menu, &pace_name(pace), Some(sel!(pickPace:)));
            item.setTag((pace * 100.0).round() as isize);
            check(&item, Some(pace) == now);
        }
        menu
    }

    fn record_shortcut(&self) {
        let handler = block2::RcBlock::new(|event: std::ptr::NonNull<NSEvent>| -> *mut NSEvent {
            // Safety: AppKit hands over a live event.
            let event = unsafe { event.as_ref() };
            let shortcut = Shortcut::from_event(event.keyCode(), event.modifierFlags());
            on_main(move |c| {
                c.with(|s| s.recorded(shortcut));
            });
            std::ptr::null_mut()
        });
        self.with(|s| {
            s.stop();
            // The old shortcut has to reach the recorder too.
            s.hotkey = None;
            s.panel.message("Press the new shortcut.\nIt needs ⌃, ⌥ or ⌘, or a function key. ⎋ keeps the current one.");
            s.message_until = None;
            s.panel.show();
            s.panel.take_keyboard();
            s.recorder = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &handler) };
        });
    }
}

impl State {
    /// Starts reading `text`. False if there are no words in it.
    pub fn read(&mut self, text: &str) -> bool {
        let sentences = sentences(text);
        if sentences.is_empty() {
            return false;
        }
        self.last_text = text.into();
        self.begin(sentences, 0);
        true
    }

    /// Everything made so far is dropped, and making starts at sentence `from`.
    fn begin(&mut self, sentences: Vec<Sentence>, from: usize) {
        self.player.clear(sentences.len());
        let id = self.newest.fetch_add(1, Ordering::Relaxed) + 1;
        let takes = sentences.iter().map(|_| None).collect();
        self.reading = Some(Reading { id, sentences, takes, next: from, asked: false, current: from, paused: false });
        self.message_until = None;
        if let Err(error) = self.player.play() {
            self.tell(&format!("The sound could not be started: {error}"), 8.0);
            return;
        }
        self.panel.playing(true);
        self.panel.show();
        self.show_icon();
        self.start_timer();
        self.tick();
    }

    fn start_timer(&mut self) {
        if self.timer.is_none() {
            let controller = CONTROLLER.with(|c| c.borrow().clone()).unwrap();
            let timer = unsafe {
                NSTimer::timerWithTimeInterval_target_selector_userInfo_repeats(1.0 / 30.0, &controller, sel!(tick:), None, true)
            };
            // Common modes: reading along goes on while a menu is open.
            unsafe { NSRunLoop::mainRunLoop().addTimer_forMode(&timer, NSRunLoopCommonModes) };
            self.timer = Some(timer);
        }
    }

    pub fn tick(&mut self) {
        if let Some(until) = self.message_until
            && Instant::now() >= until
        {
            self.message_until = None;
            self.panel.hide();
        }
        let Some(reading) = &mut self.reading else {
            if self.message_until.is_none()
                && let Some(timer) = self.timer.take()
            {
                timer.invalidate();
            }
            return;
        };

        let (heard, made) = (self.player.heard(), self.player.len());
        if !reading.paused {
            let _ = self.player.keep_running();
        }
        if !reading.asked && reading.next < reading.sentences.len() && made - heard < AHEAD * SAMPLE_RATE {
            reading.asked = true;
            let text = reading.sentences[reading.next].text.clone();
            let _ = self.jobs.send(Job { reading: reading.id, index: reading.next, text, voice: self.voice.clone() });
        }
        if let Some(now) = reading.takes.iter().rposition(|t| t.as_ref().is_some_and(|t| t.start <= heard)) {
            reading.current = now;
        }

        let sentence = &reading.sentences[reading.current];
        let mut spoken = 0;
        let mut rest: usize = reading.sentences[reading.current + 1..].iter().map(|s| s.text.len()).sum();
        if let Some(take) = &reading.takes[reading.current] {
            spoken = take.words.iter().take_while(|w| w.1 <= heard).last().map_or(0, |w| w.0);
        }
        rest += sentence.text.len() - spoken;
        self.panel.sentence(&sentence.text, spoken);
        if self.models_ready {
            self.panel.time_left(&time_left(rest, self.pace));
        } else {
            self.panel.time_left("Loading the voice…");
        }

        if reading.next == reading.sentences.len() && heard == made {
            self.stop();
        }
    }

    /// A sentence came back from the other thread.
    fn made(&mut self, id: u64, index: usize, speech: Result<Speech, String>) {
        let Some(reading) = &mut self.reading else { return };
        if reading.id != id || reading.next != index {
            return;
        }
        reading.asked = false;
        reading.next += 1;
        let sentence = &reading.sentences[index];
        match speech {
            Ok(speech) => {
                let start = self.player.add(&speech.audio, if sentence.ends_paragraph { 0.55 } else { 0.22 });
                // A word lights up together with the punctuation after it.
                let ends = speech.words.iter().skip(1).map(|w| w.range.start).chain([sentence.text.len()]);
                let words = speech.words.iter().zip(ends);
                let words = words.map(|(w, end)| (end, start + (w.from * SAMPLE_RATE as f32) as usize)).collect();
                reading.takes[index] = Some(Take { start, end: self.player.len(), words });
            }
            Err(error) if reading.sentences.len() == 1 => {
                self.stop();
                self.tell(&format!("That could not be read: {error}"), 8.0);
            }
            // One bad sentence should not end a long text.
            Err(error) => eprintln!("skipped a sentence: {error}"),
        }
    }

    pub fn play_pause(&mut self) {
        let Some(reading) = &mut self.reading else { return };
        reading.paused = !reading.paused;
        let paused = reading.paused;
        if paused {
            self.player.pause();
        } else if let Err(error) = self.player.play() {
            self.tell(&format!("The sound could not be started: {error}"), 8.0);
            return;
        }
        self.panel.playing(!paused);
        self.panel.show();
        self.show_icon();
    }

    /// One sentence on, or back. Back first returns to the start of this one.
    pub fn step(&mut self, by: isize) {
        let heard = self.player.heard();
        let Some(reading) = &mut self.reading else { return };
        let start = reading.takes[reading.current].as_ref().map_or(heard, |t| t.start);
        let well_in = heard.saturating_sub(start) > SAMPLE_RATE * 3 / 2;
        let to = if by < 0 && well_in { reading.current as isize } else { reading.current as isize + by };
        if to >= reading.sentences.len() as isize {
            return self.stop();
        }
        self.go_to(to.max(0) as usize);
    }

    fn go_to(&mut self, index: usize) {
        let Some(reading) = &mut self.reading else { return };
        if let Some(take) = &reading.takes[index] {
            self.player.seek(take.start);
            reading.current = index;
            if reading.paused {
                self.play_pause();
            }
        } else {
            let sentences = std::mem::take(&mut reading.sentences);
            self.begin(sentences, index);
        }
    }

    pub fn stop(&mut self) {
        self.newest.fetch_add(1, Ordering::Relaxed);
        self.reading = None;
        self.message_until = None;
        self.player.stop();
        self.player.clear(0);
        self.panel.hide();
        self.show_icon();
    }

    fn use_voice(&mut self, voice: String) {
        if voice == self.voice {
            return;
        }
        let name = NSString::from_str(&voice);
        unsafe { NSUserDefaults::standardUserDefaults().setObject_forKey(Some(&name), ns_string!("Voice")) };
        self.voice = voice;
        self.show_choices();
        // Say the current sentence again, in the new voice.
        if let Some(reading) = &mut self.reading {
            let (index, sentences) = (reading.current, std::mem::take(&mut reading.sentences));
            self.begin(sentences, index);
        } else if self.models_ready {
            let name = nice_name(&self.voice);
            self.read(&format!("Hello, I am {name}. This is how I sound when I read to you."));
        }
    }

    fn use_pace(&mut self, pace: f32) {
        self.pace = pace;
        self.player.set_pace(pace);
        NSUserDefaults::standardUserDefaults().setFloat_forKey(pace, ns_string!("Pace"));
        self.show_choices();
    }

    fn show_choices(&self) {
        self.panel.voice.setTitle(&NSString::from_str(&nice_name(&self.voice)));
        self.panel.pace.setTitle(&NSString::from_str(&pace_name(self.pace)));
    }

    fn show_icon(&self) {
        let reading = self.reading.as_ref().is_some_and(|r| !r.paused);
        let name = if reading { ns_string!("waveform.circle.fill") } else { ns_string!("waveform.circle") };
        let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(name, Some(ns_string!("Aloud")));
        if let Some(button) = self.menu_item.button(MainThreadMarker::new().unwrap()) {
            button.setImage(image.as_deref());
        }
    }

    /// Shows a message for some seconds. While reading, the reading wins.
    fn tell(&mut self, text: &str, seconds: f32) {
        if self.reading.is_some() {
            return;
        }
        self.panel.message(text);
        self.panel.show();
        self.message_until = Some(Instant::now() + std::time::Duration::from_secs_f32(seconds));
        self.start_timer();
    }

    fn introduce(&mut self) {
        let text = if self.hotkey.is_some() {
            format!("Aloud is ready. Select text in any app and press {}. Press it again to pause.", self.shortcut)
        } else {
            format!("Aloud is ready, but another app already uses {}. Choose a different shortcut from the menu bar.", self.shortcut)
        };
        self.tell(&text, 12.0);
    }

    fn recorded(&mut self, shortcut: Shortcut) {
        const ESCAPE: u16 = 53;
        let cancelled = shortcut.key == ESCAPE && !shortcut.is_usable();
        if !cancelled && !shortcut.is_usable() {
            return;
        }
        if let Some(recorder) = self.recorder.take() {
            unsafe { NSEvent::removeMonitor(&recorder) };
        }
        let before = self.shortcut;
        if !cancelled {
            self.shortcut = shortcut;
        }
        self.hotkey = Hotkey::register(self.shortcut);
        if self.hotkey.is_none() {
            self.shortcut = before;
            self.hotkey = Hotkey::register(before);
            return self.tell(&format!("Another app already uses {shortcut}, so the shortcut is still {before}."), 6.0);
        }
        NSUserDefaults::standardUserDefaults().setInteger_forKey(self.shortcut.to_number() as isize, ns_string!("Shortcut"));
        self.tell(&format!("The shortcut is {}.", self.shortcut), 3.0);
    }

    fn models_loaded(&mut self, result: Result<(), String>) {
        let settings = NSUserDefaults::standardUserDefaults();
        match result {
            Ok(()) => {
                self.models_ready = true;
                if !settings.boolForKey(ns_string!("Prepared")) {
                    settings.setBool_forKey(true, ns_string!("Prepared"));
                    self.introduce();
                }
            }
            Err(error) => {
                self.stop();
                self.tell(&format!("The voice could not be loaded. {error}"), 60.0);
            }
        }
    }

    /// For the self-test: sentence, samples heard, samples made.
    pub fn progress(&self) -> Option<(usize, usize, usize)> {
        self.reading.as_ref().map(|r| (r.current, self.player.heard(), self.player.len()))
    }

    pub fn is_ready(&self) -> bool {
        self.models_ready
    }

    pub fn panel(&self) -> &Panel {
        &self.panel
    }

    pub fn player(&self) -> &Player {
        &self.player
    }

    /// Checks that takes follow each other on the track without overlap.
    pub fn takes_line_up(&self) -> bool {
        self.reading.as_ref().is_some_and(|r| {
            let takes: Vec<&Take> = r.takes.iter().flatten().collect();
            takes.windows(2).all(|pair| pair[0].end == pair[1].start) && takes.iter().all(|t| t.words.iter().all(|w| w.1 < t.end))
        })
    }
}

/// The models live on one thread of their own, from loading to the last word.
fn start_speaking_thread(folder: PathBuf, newest: Arc<AtomicU64>) -> Sender<Job> {
    let (jobs, inbox) = channel::<Job>();
    thread::Builder::new()
        .name("speech".into())
        .spawn(move || {
            let loaded = Speaker::load(&folder).and_then(|mut speaker| {
                speaker.warm_up(|_, _| {})?;
                speaker.say("Ready.", "af_heart")?;
                Ok(speaker)
            });
            let mut speaker = match loaded {
                Ok(speaker) => speaker,
                Err(error) => return on_main(move |c| { c.with(|s| s.models_loaded(Err(error))); }),
            };
            on_main(|c| { c.with(|s| s.models_loaded(Ok(()))); });
            for job in inbox {
                if job.reading != newest.load(Ordering::Relaxed) {
                    continue;
                }
                let speech = objc2::rc::autoreleasepool(|_| speaker.say(&job.text, &job.voice));
                on_main(move |c| { c.with(|s| s.made(job.reading, job.index, speech)); });
            }
        })
        .expect("a thread for the voice");
    jobs
}

fn find_voices(folder: &std::path::Path) -> Vec<String> {
    let files = std::fs::read_dir(folder.join("voices")).into_iter().flatten().flatten();
    let mut voices: Vec<String> =
        files.filter_map(|f| Some(f.file_name().to_str()?.strip_suffix(".bin")?.to_string())).collect();
    // Kokoro's own best voice first, the rest by name.
    voices.sort_by_key(|v| (v != "af_heart", v.clone()));
    voices
}

fn nice_name(voice: &str) -> String {
    let name = voice.split_once('_').map_or(voice, |(_, name)| name);
    name[..1].to_uppercase() + &name[1..]
}

fn pace_name(pace: f32) -> String {
    format!("{pace}×")
}

fn time_left(characters: usize, pace: f32) -> String {
    let seconds = characters as f32 / 15.0 / pace;
    match seconds {
        s if s < 50.0 => format!("{} s left", ((s / 5.0).ceil() * 5.0) as u32),
        s if s < 3600.0 => format!("{} min left", (s / 60.0).round() as u32),
        s => format!("{:.1} h left", s / 3600.0),
    }
}

fn check(item: &NSMenuItem, on: bool) {
    item.setState(if on { NSControlStateValueOn } else { NSControlStateValueOff });
}

fn pop_up(menu: Option<Retained<NSMenu>>, view: &NSView) {
    if let Some(menu) = menu {
        let above = NSPoint::new(0.0, view.bounds().size.height + 4.0);
        menu.popUpMenuPositioningItem_atLocation_inView(None, above, Some(view));
    }
}
