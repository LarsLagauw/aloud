//! The small glass panel that shows what is being read.

use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Sel};
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::*;
use objc2_foundation::*;

const WIDTH: f64 = 540.0;
const HEIGHT: f64 = 134.0;
const EDGE: f64 = 24.0;
/// About three lines of text. Longer sentences turn the page.
const PAGE: usize = 142;

define_class!(
    // Safety: NSPanel has no subclassing requirements, and nothing here is dropped by hand.
    #[unsafe(super(NSPanel))]
    #[thread_kind = MainThreadOnly]
    #[name = "AloudPanel"]
    struct Window;

    impl Window {
        // Borderless windows normally refuse the keyboard; recording a shortcut needs it.
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key(&self) -> bool {
            true
        }
    }
);

pub struct Panel {
    window: Retained<Window>,
    words: Retained<NSTextField>,
    time: Retained<NSTextField>,
    play: Retained<NSButton>,
    pub voice: Retained<NSButton>,
    pub pace: Retained<NSButton>,
    controls: Vec<Retained<NSView>>,
    shown: std::cell::RefCell<(String, usize)>,
}

impl Panel {
    /// `target` receives `playPause:`, `back:`, `forward:`, `close:`,
    /// `showVoices:` and `showPaces:`.
    pub fn new(mtm: MainThreadMarker, target: &AnyObject) -> Self {
        let frame = NSRect::new(NSPoint::ZERO, NSSize::new(WIDTH, HEIGHT));
        let window: Retained<Window> = unsafe {
            msg_send![
                super(Window::alloc(mtm).set_ivars(())),
                initWithContentRect: frame,
                styleMask: NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
                backing: NSBackingStoreType::Buffered,
                defer: false,
            ]
        };
        window.setLevel(NSFloatingWindowLevel);
        window.setCollectionBehavior(NSWindowCollectionBehavior::CanJoinAllSpaces | NSWindowCollectionBehavior::FullScreenAuxiliary);
        window.setOpaque(false);
        window.setBackgroundColor(Some(&NSColor::clearColor()));
        window.setHasShadow(true);
        window.setHidesOnDeactivate(false);
        window.setMovableByWindowBackground(true);
        window.setBecomesKeyOnlyIfNeeded(true);
        window.setTitle(ns_string!("Aloud"));

        let content = NSView::initWithFrame(NSView::alloc(mtm), frame);
        let words = label(mtm, 17.0, NSFontWeight::from(unsafe { NSFontWeightMedium }));
        words.setMaximumNumberOfLines(3);
        words.setFrame(NSRect::new(NSPoint::new(EDGE - 2.0, 52.0), NSSize::new(WIDTH - 2.0 * EDGE + 4.0, 66.0)));
        content.addSubview(&words);

        let button = |x: f64, width: f64, action: Sel| {
            let button = NSButton::initWithFrame(
                NSButton::alloc(mtm),
                NSRect::new(NSPoint::new(x, 12.0), NSSize::new(width, 30.0)),
            );
            button.setBordered(false);
            button.setRefusesFirstResponder(true);
            unsafe {
                button.setTarget(Some(target));
                button.setAction(Some(action));
            }
            content.addSubview(&button);
            button
        };
        let middle = WIDTH / 2.0;
        let back = button(middle - 62.0, 36.0, sel!(back:));
        let play = button(middle - 18.0, 36.0, sel!(playPause:));
        let forward = button(middle + 26.0, 36.0, sel!(forward:));
        let close = button(WIDTH - EDGE - 21.0, 28.0, sel!(close:));
        symbol(&back, "backward.fill", "Previous sentence", 14.0);
        symbol(&play, "pause.fill", "Pause", 20.0);
        symbol(&forward, "forward.fill", "Next sentence", 14.0);
        symbol(&close, "xmark", "Stop and close", 13.0);
        let voice = button(EDGE, 74.0, sel!(showVoices:));
        let pace = button(EDGE + 80.0, 46.0, sel!(showPaces:));
        for (button, help) in [(&voice, "Voice"), (&pace, "Speed")] {
            button.setAlignment(NSTextAlignment::Left);
            button.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(13.0, unsafe { NSFontWeightMedium })));
            button.setContentTintColor(Some(&NSColor::secondaryLabelColor()));
            button.setToolTip(Some(&NSString::from_str(help)));
        }

        let time = label(mtm, 13.0, unsafe { NSFontWeightRegular });
        time.setFont(Some(&NSFont::monospacedDigitSystemFontOfSize_weight(13.0, unsafe { NSFontWeightRegular })));
        time.setTextColor(Some(&NSColor::secondaryLabelColor()));
        time.setAlignment(NSTextAlignment::Right);
        time.setFrame(NSRect::new(NSPoint::new(middle + 70.0, 17.0), NSSize::new(145.0, 18.0)));
        content.addSubview(&time);

        window.setContentView(Some(&glass(mtm, frame, &content)));
        let controls = [&back, &play, &forward, &voice, &pace].map(|b| Retained::into_super(Retained::into_super(b.clone())));
        let panel = Self { window, words, time, play, voice, pace, controls: controls.into(), shown: Default::default() };
        panel.place(mtm);
        panel
    }

    /// Where it was left last time, or low in the middle of the main screen.
    fn place(&self, mtm: MainThreadMarker) {
        let name = ns_string!("Panel");
        if !self.window.setFrameUsingName(name)
            && let Some(screen) = NSScreen::mainScreen(mtm)
        {
            let area = screen.visibleFrame();
            self.window.setFrameOrigin(NSPoint::new(
                area.origin.x + (area.size.width - WIDTH) / 2.0,
                area.origin.y + 40.0,
            ));
        }
        self.window.setFrameAutosaveName(name);
    }

    pub fn show(&self) {
        self.window.setAlphaValue(1.0);
        self.window.orderFrontRegardless();
    }

    pub fn hide(&self) {
        self.window.orderOut(None);
    }

    /// Takes the keyboard without bringing the whole app to the front.
    pub fn take_keyboard(&self) {
        self.window.makeKeyWindow();
    }

    /// A sentence, with everything before byte `spoken` already said.
    pub fn sentence(&self, text: &str, spoken: usize) {
        let mut shown = self.shown.borrow_mut();
        if shown.0 == text && shown.1 == spoken {
            return;
        }
        *shown = (text.into(), spoken);
        self.controls.iter().for_each(|c| c.setHidden(false));

        let (from, to) = page(text, spoken);
        let said = &text[from..spoken.clamp(from, to)];
        let coming = &text[spoken.clamp(from, to)..to];
        let line = NSMutableAttributedString::new();
        for (part, color) in [(said, NSColor::labelColor()), (coming, NSColor::tertiaryLabelColor())] {
            let color: &AnyObject = &color;
            let attributes = NSDictionary::from_slices(&[unsafe { NSForegroundColorAttributeName }], &[color]);
            let part = unsafe {
                NSAttributedString::initWithString_attributes(NSAttributedString::alloc(), &NSString::from_str(part), Some(&attributes))
            };
            line.appendAttributedString(&part);
        }
        let font = self.words.font().unwrap();
        let font: &AnyObject = &font;
        unsafe { line.addAttribute_value_range(NSFontAttributeName, font, NSRange::new(0, line.length())) };
        self.words.setAttributedStringValue(&line);
    }

    /// Something to tell, with nothing to play.
    pub fn message(&self, text: &str) {
        *self.shown.borrow_mut() = Default::default();
        self.controls.iter().for_each(|c| c.setHidden(true));
        self.time.setStringValue(ns_string!(""));
        self.words.setTextColor(Some(&NSColor::labelColor()));
        self.words.setStringValue(&NSString::from_str(text));
    }

    pub fn playing(&self, playing: bool) {
        let (name, help) = if playing { ("pause.fill", "Pause") } else { ("play.fill", "Play") };
        symbol(&self.play, name, help, 20.0);
    }

    pub fn time_left(&self, text: &str) {
        self.time.setStringValue(&NSString::from_str(text));
    }

    /// A picture of the panel, for the self-test. Glass itself does not show up.
    pub fn picture(&self) -> Option<Retained<NSData>> {
        let view = self.window.contentView()?;
        let picture = view.bitmapImageRepForCachingDisplayInRect(view.bounds())?;
        view.cacheDisplayInRect_toBitmapImageRep(view.bounds(), &picture);
        unsafe { picture.representationUsingType_properties(NSBitmapImageFileType::PNG, &NSDictionary::new()) }
    }
}

fn label(mtm: MainThreadMarker, size: f64, weight: NSFontWeight) -> Retained<NSTextField> {
    let label = NSTextField::wrappingLabelWithString(ns_string!(""), mtm);
    label.setFont(Some(&NSFont::systemFontOfSize_weight(size, weight)));
    label.setSelectable(false);
    label
}

fn symbol(button: &NSButton, name: &str, help: &str, size: f64) {
    let help = NSString::from_str(help);
    let image = NSImage::imageWithSystemSymbolName_accessibilityDescription(&NSString::from_str(name), Some(&help));
    let style = NSImageSymbolConfiguration::configurationWithPointSize_weight(size, unsafe { NSFontWeightSemibold });
    button.setImage(image.and_then(|i| i.imageWithSymbolConfiguration(&style)).as_deref());
    button.setImagePosition(NSCellImagePosition::ImageOnly);
    button.setToolTip(Some(&help));
}

/// Liquid Glass from macOS 26 on, frosted glass before that.
fn glass(mtm: MainThreadMarker, frame: NSRect, content: &NSView) -> Retained<NSView> {
    const RADIUS: f64 = 28.0;
    if AnyClass::get(c"NSGlassEffectView").is_some() {
        let glass = NSGlassEffectView::initWithFrame(NSGlassEffectView::alloc(mtm), frame);
        glass.setCornerRadius(RADIUS);
        glass.setContentView(Some(content));
        return Retained::into_super(glass);
    }
    let frosted = NSVisualEffectView::initWithFrame(NSVisualEffectView::alloc(mtm), frame);
    frosted.setMaterial(NSVisualEffectMaterial::HUDWindow);
    frosted.setState(NSVisualEffectState::Active);
    frosted.setWantsLayer(true);
    if let Some(layer) = frosted.layer() {
        layer.setCornerRadius(RADIUS);
        layer.setMasksToBounds(true);
    }
    frosted.addSubview(content);
    Retained::into_super(frosted)
}

/// The part of a long sentence to show: whole words, and the same part until
/// all of it has been said.
fn page(text: &str, spoken: usize) -> (usize, usize) {
    let mut from = 0;
    loop {
        let rest = &text[from..];
        let Some((limit, _)) = rest.char_indices().nth(PAGE) else { return (from, text.len()) };
        let end = rest[..limit].rfind(' ').map_or(from + limit, |space| from + space + 1);
        if spoken <= end {
            return (from, end);
        }
        from = end;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_sentences_turn_the_page_between_words() {
        let text = "word ".repeat(60);
        let (from, to) = page(&text, 0);
        assert_eq!((from, to), (0, 140));
        assert_eq!(page(&text, 140), (0, 140));
        assert_eq!(page(&text, 145), (140, 280));
        assert_eq!(page(&text, 290), (280, 300));
        assert_eq!(page("Short.", 3), (0, 6));
    }
}
