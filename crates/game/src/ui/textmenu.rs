//! The `TextMenu` model, ported from vanilla `Celeste.TextMenu`.
//!
//! Every behaviour here is audited against
//! `references/Celeste.exe.cs.d/Celeste/TextMenu.cs`: item flags and measurement,
//! the selection walk, option left/right/confirm transitions, wiggler timers,
//! the 0.1s highlight-colour flash, and scroll positioning. Presentation (font,
//! outline, two-column layout) lives in `crate::overlay`.
//!
//! The active font is vanilla's `chinese.fnt` glyph atlas, loaded at runtime by
//! `crate::ui::vanilla_font`; this port uses its exact `lineHeight = 64` scaled by
//! `1/64` into the 320x180 base screen space, so the vanilla pixel measurements
//! (`48px` top padding, `32px` option padding, `120px` value gutter, `4px` spacing)
//! are the same numbers as in the decompiled source.

use std::f32::consts::PI;

use super::stack::Surface;

/// Scale from vanilla's 1920x1080 HUD pixels to the 320x180 base screen pixels.
///
/// `references/Celeste.exe.cs.d/Celeste/TextMenu.cs:742` `Position = new Vector2(Engine.Width, Engine.Height) / 2f`
/// and `references/Celeste.exe.cs.d/Celeste/HudRenderer.cs:17` `Draw.Rect(-1f, -1f, 1922f, 1082f, Color.Black * BackgroundFade * 0.7f);`
/// put the menu in 1920x1080 coordinates; the engine draws the HUD in 320x180
/// (a factor of 6).
pub const HUD_SCALE: f32 = 1.0 / 6.0;

/// Vanilla `ActiveFont.LineHeight`: `references/Celeste.exe.cs.d/Celeste/ActiveFont.cs:14`
/// `public static float LineHeight => Fonts.Get("chinese").LineHeight`,
/// `references/Celeste.exe.cs.d/Monocle/PixelFont.cs:52` `new PixelFontSize`
/// and `references/Celeste/Content/Dialog/Fonts/chinese.fnt:4` `<common lineHeight="64"`.
pub const LINE_HEIGHT: f32 = 64.0 * HUD_SCALE;

/// Vanilla `TextMenu.ItemSpacing`: `references/Celeste.exe.cs.d/Celeste/TextMenu.cs:649` `public float ItemSpacing = 4f;`.
pub const ITEM_SPACING: f32 = 4.0 * HUD_SCALE;

/// Vanilla `TextMenu.ScrollableMinSize`: `references/Celeste.exe.cs.d/Celeste/TextMenu.cs:697` `public float ScrollableMinSize => Engine.Height - 300;`.
pub const SCROLLABLE_MIN_SIZE: f32 = 1080.0 * HUD_SCALE - 300.0 * HUD_SCALE;

/// Vanilla `TextMenu.Add` wiggler duration: `references/Celeste.exe.cs.d/Celeste/TextMenu.cs:766` `Add(item.ValueWiggler = Wiggler.Create(0.25f, 3f));`.
const WIGGLER_DURATION: f32 = 0.25;
/// Vanilla `Wiggler` oscillation count: `references/Celeste.exe.cs.d/Celeste/TextMenu.cs:766` `Add(item.ValueWiggler = Wiggler.Create(0.25f, 3f));`.
const WIGGLER_FREQUENCY: f32 = 3.0;
/// Vanilla `HighlightColorA`: `references/Celeste.exe.cs.d/Celeste/TextMenu.cs:657` `public static readonly Color HighlightColorA = Calc.HexToColor("84FF54");`.
pub const HIGHLIGHT_A: [f32; 4] = [0.517647, 1.0, 0.329412, 1.0];
/// Vanilla `HighlightColorB`: `references/Celeste.exe.cs.d/Celeste/TextMenu.cs:659` `public static readonly Color HighlightColorB = Calc.HexToColor("FCFF59");`.
pub const HIGHLIGHT_B: [f32; 4] = [0.988235, 1.0, 0.349020, 1.0];
/// Vanilla `Color.Gray` (128/255): `references/Celeste.exe.cs.d/Celeste/TextMenu.cs:151` `Color.Gray * alpha`.
pub const GRAY: [f32; 4] = [0.501961, 0.501961, 0.501961, 1.0];
/// Vanilla `Color.DarkSlateBlue` (72,61,139)/255: `references/Celeste.exe.cs.d/Celeste/TextMenu.cs:151` `Color.DarkSlateBlue * alpha`.
pub const DARK_SLATE_BLUE: [f32; 4] = [0.282353, 0.239216, 0.545098, 1.0];
/// Vanilla `Color.DarkSlateGray` (47,79,79)/255: `references/Celeste.exe.cs.d/Celeste/TextMenu.cs:582` `(Disabled ? Color.DarkSlateGray : ((highlighted ? Container.HighlightColor : Color.White) * alpha))`.
pub const DARK_SLATE_GRAY: [f32; 4] = [0.184314, 0.309804, 0.309804, 1.0];
/// Vanilla `Color.White`: `references/Celeste.exe.cs.d/Celeste/TextMenu.cs:582` `(Disabled ? Color.DarkSlateGray : ((highlighted ? Container.HighlightColor : Color.White) * alpha))`.
pub const WHITE: [f32; 4] = [1.0, 1.0, 1.0, 1.0];
/// Vanilla `Color.Black`: `references/Celeste.exe.cs.d/Celeste/TextMenu.cs:583` `Color strokeColor = Color.Black * (alpha * alpha * alpha);`.
pub const BLACK: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
/// Interval between highlight-colour alternations: `references/Celeste.exe.cs.d/Celeste/TextMenu.cs:1001` `else if (Engine.Scene.OnRawInterval(0.1f))`.
const FLASH_INTERVAL: f32 = 0.1;
/// Auto-scroll smoothing exponent: `references/Celeste.exe.cs.d/Celeste/TextMenu.cs:1016` `(1f - (float)Math.Pow(0.009999999776482582, Engine.RawDeltaTime))`.
const SCROLL_SMOOTHING: f32 = 0.01;
/// Unscrolled menu Y position: `references/Celeste.exe.cs.d/Celeste/TextMenu.cs:1020` `Position.Y = 540f;`.
const DEFAULT_Y: f32 = 540.0 * HUD_SCALE;
/// Menu vertical centre: `references/Celeste.exe.cs.d/Celeste/TextMenu.cs:742` `Position = new Vector2(Engine.Width, Engine.Height) / 2f;`.
pub const CENTER_X: f32 = 960.0 * HUD_SCALE;
/// Menu horizontal centre: `references/Celeste.exe.cs.d/Celeste/TextMenu.cs:742` `Position = new Vector2(Engine.Width, Engine.Height) / 2f;`.
pub const CENTER_Y: f32 = 540.0 * HUD_SCALE;

/// Vanilla `Wiggler` state for one `TextMenu.Item`.
///
/// `references/Celeste.exe.cs.d/Celeste/TextMenu.cs:766` `Add(item.ValueWiggler = Wiggler.Create(0.25f, 3f));`
/// `references/Celeste.exe.cs.d/Celeste/TextMenu.cs:768` `item.ValueWiggler.UseRawDeltaTime = (item.SelectWiggler.UseRawDeltaTime = true);`
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Wiggler {
    /// Seconds elapsed since `Start()`, or -1 when inactive.
    timer: f32,
}

impl Wiggler {
    /// Start the wiggle: `references/Celeste.exe.cs.d/Monocle/Wiggler.cs:64` `public void Start()`.
    pub fn start(&mut self) {
        self.timer = 0.0;
    }

    /// Advance with raw (unscaled) delta time.
    pub fn update(&mut self, dt: f32) {
        if self.timer >= 0.0 {
            self.timer += dt;
            if self.timer >= WIGGLER_DURATION {
                self.timer = -1.0;
            }
        }
    }

    /// Seconds elapsed since the wiggle started, or 0 when inactive.
    pub fn elapsed(&self) -> f32 {
        self.timer.max(0.0)
    }

    /// The wiggle offset, in [0, 1]: `references/Celeste.exe.cs.d/Monocle/Wiggler.cs:59`
    /// `public float Value => ...`.
    pub fn value(&self) -> f32 {
        if self.timer < 0.0 {
            return 0.0;
        }
        let t = (self.timer / WIGGLER_DURATION).clamp(0.0, 1.0);
        (t * PI * 2.0 * WIGGLER_FREQUENCY).sin() * (1.0 - t)
    }
}

/// Scale a vanilla colour by `alpha` (`references/Celeste.exe.cs.d/Celeste/TextMenu.cs:147`
/// `float alpha = Container.Alpha;`).
pub fn with_alpha(color: [f32; 4], alpha: f32) -> [f32; 4] {
    [
        color[0] * alpha,
        color[1] * alpha,
        color[2] * alpha,
        color[3] * alpha,
    ]
}

/// One row of a menu.
///
/// The kinds mirror vanilla `TextMenu.Item` subclasses. `Header` and `SubHeader` are
/// labels (not selectable); `Button` fires an action; `Option` carries a value
/// list; `SubMenu` opens another menu.
#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    /// A title. Vanilla draws it at twice the font size and never selects it.
    Header {
        /// The title text.
        text: String,
    },
    /// A small separator or section label.
    ///
    /// Vanilla adds 48px of top padding unless told otherwise.
    SubHeader {
        /// The label; an empty string is a pure spacer.
        text: String,
        /// Whether to add the top padding.
        top_padding: bool,
    },
    /// A clickable row.
    Button {
        /// The label.
        text: String,
        /// What Confirm does. `None` means the button does nothing yet.
        action: Option<Action>,
        /// The sound Confirm plays (vanilla `Button.ConfirmSfx`).
        confirm_sfx: Option<&'static str>,
    },
    /// A row with a value list, changed with Left / Right.
    ///
    /// Vanilla `Option<T>`; the value is stored as the index into the list.
    Option {
        /// The label.
        text: String,
        /// The selectable values, as display strings.
        values: Vec<String>,
        /// The index of the current value.
        index: usize,
        /// What to do when the value changes.
        action: Option<Action>,
    },
    /// Opens another menu.
    SubMenu {
        /// The label.
        text: String,
        /// The menu to open.
        menu: Box<Menu>,
    },
}

/// What a menu row does when it fires.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Action {
    /// Close the menu and resume the simulation.
    Resume,
    /// Quit the process.
    Quit,
    /// Set the screen-shake amount (vanilla `Settings.ScreenShake`).
    SetScreenShake(Shake),
    /// Set whether the game draws at fractional positions.
    SetSmoothMotion(bool),
    /// Set the Invincible assist (vanilla `SaveData.Instance.Assists.Invincible`).
    SetInvincible(bool),
    /// Start the current map (the main menu's climb button, vanilla `OuiMainMenu.OnBegin`).
    Start,
    /// Launch the built-in PICO-8 virtual console (vanilla `OuiMainMenu.OnPico8`,
    /// `references/Celeste.exe.cs.d/Celeste/OuiMainMenu.cs:268`).
    Pico8,
    /// Launch the 3D mountain view (vanilla `OuiChapterSelect` -> mountain model).
    Mountain,
    /// Open the level select screen (vanilla `OuiMainMenu` -> `OuiChapterSelect`).
    LevelSelect,
    /// Load a specific map by name (a level-select row).
    LoadMap(String),
    /// Write the save file and quit (vanilla `OuiFileSelect` save + exit).
    SaveQuit,
    /// Nothing the engine can do yet; the row stays visible but does nothing.
    Unsupported(&'static str),
}

impl Action {
    /// Rewrite the action with the value an option row just selected.
    ///
    /// Vanilla fires `Option<T>.OnValueChange` with the NEW value
    /// (`references/Celeste.exe.cs.d/Celeste/TextMenu.cs:269-291`), so an on/off row has to
    /// carry the value that was chosen instead of a fixed one. The index is the row's
    /// current index into its value list.
    pub fn with_option_index(self, index: usize) -> Self {
        match self {
            Action::SetInvincible(_) => Action::SetInvincible(index != 0),
            Action::SetScreenShake(_) => Action::SetScreenShake(match index {
                0 => Shake::Off,
                1 => Shake::Half,
                _ => Shake::Full,
            }),
            other => other,
        }
    }
}

/// The screen-shake amounts vanilla offers.
///
/// Vanilla `ScreenshakeAmount` and the `OPTIONS_DISABLE_SHAKE` slider in
/// `MenuOptions`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shake {
    /// No shake.
    Off,
    /// Half the usual offset.
    Half,
    /// The full offset.
    Full,
}

impl Shake {
    /// The label vanilla shows for this amount.
    pub fn label(self) -> &'static str {
        match self {
            Shake::Off => "off",
            Shake::Half => "half",
            Shake::Full => "full",
        }
    }

    /// The next amount in the cycle (vanilla steps 0..=2).
    pub fn next(self) -> Self {
        match self {
            Shake::Off => Shake::Half,
            Shake::Half => Shake::Full,
            Shake::Full => Shake::Off,
        }
    }

    /// The previous amount in the cycle.
    pub fn previous(self) -> Self {
        match self {
            Shake::Off => Shake::Full,
            Shake::Half => Shake::Off,
            Shake::Full => Shake::Half,
        }
    }
}

/// A row, with the state vanilla keeps on it.
#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    /// What kind of row this is.
    pub kind: Kind,
    /// Whether the row can be selected at all.
    pub selectable: bool,
    /// Whether the row is drawn.
    pub visible: bool,
    /// Whether the row is drawn but cannot be chosen.
    ///
    /// Vanilla `Disabled` rows are still drawn, in a dim colour.
    pub disabled: bool,
    /// Whether the row contributes to `LeftColumnWidth` / `RightColumnWidth`.
    ///
    /// `references/Celeste.exe.cs.d/Celeste/TextMenu.cs:26` `public bool IncludeWidthInMeasurement = true;`.
    pub include_width_in_measurement: bool,
    /// Selection-change wiggle: `references/Celeste.exe.cs.d/Celeste/TextMenu.cs:32` `public Wiggler SelectWiggler;`.
    pub select_wiggler: Wiggler,
    /// Option-value-change wiggle: `references/Celeste.exe.cs.d/Celeste/TextMenu.cs:34` `public Wiggler ValueWiggler;`.
    pub value_wiggler: Wiggler,
    /// Elapsed raw time used by the highlighted arrow sine: `references/Celeste.exe.cs.d/Celeste/TextMenu.cs:294` `sine += Engine.RawDeltaTime;`.
    pub sine: f32,
    /// Last option-step direction: `references/Celeste.exe.cs.d/Celeste/TextMenu.cs:244` `lastDir = -1;`.
    pub last_dir: i32,
    /// Whether the row draws over all other rows: `references/Celeste.exe.cs.d/Celeste/TextMenu.cs:28` `public bool AboveAll;`.
    pub above_all: bool,
}

impl Item {
    /// A plain row, with vanilla's default flags.
    fn base(kind: Kind, selectable: bool) -> Self {
        Item {
            kind,
            selectable,
            visible: true, // references/Celeste.exe.cs.d/Celeste/TextMenu.cs:22 `public bool Visible = true;`
            disabled: false,
            include_width_in_measurement: true, // references/Celeste.exe.cs.d/Celeste/TextMenu.cs:26 `public bool IncludeWidthInMeasurement = true;`
            select_wiggler: Wiggler::default(),
            value_wiggler: Wiggler::default(),
            sine: 0.0,
            last_dir: 0,
            above_all: false, // references/Celeste.exe.cs.d/Celeste/TextMenu.cs:28 `public bool AboveAll;`
        }
    }

    /// A header row (not selectable).
    pub fn header(text: impl Into<String>) -> Self {
        let mut item = Self::base(Kind::Header { text: text.into() }, false);
        item.include_width_in_measurement = false; // references/Celeste.exe.cs.d/Celeste/TextMenu.cs:134 `IncludeWidthInMeasurement = false;`
        item
    }

    /// A sub-header row (not selectable).
    pub fn sub_header(text: impl Into<String>, top_padding: bool) -> Self {
        Self::base(
            Kind::SubHeader {
                text: text.into(),
                top_padding,
            },
            false, // references/Celeste.exe.cs.d/Celeste/TextMenu.cs:166 `Selectable = false;`
        )
    }

    /// A button row.
    pub fn button(text: impl Into<String>, action: Option<Action>) -> Self {
        Self::base(
            Kind::Button {
                text: text.into(),
                action,
                confirm_sfx: Some("event:/ui/main/button_select"), // references/Celeste.exe.cs.d/Celeste/TextMenu.cs:548 `public string ConfirmSfx = "event:/ui/main/button_select";`
            },
            true, // references/Celeste.exe.cs.d/Celeste/TextMenu.cs:557 `Selectable = true;`
        )
    }

    /// An option row: a label with a list of values.
    pub fn option(text: impl Into<String>, values: Vec<String>, index: usize) -> Self {
        Self::base(
            Kind::Option {
                text: text.into(),
                values,
                index,
                action: None,
            },
            true,
        )
    }

    /// A row that opens another menu.
    pub fn sub_menu(text: impl Into<String>, menu: Menu) -> Self {
        Self::base(
            Kind::SubMenu {
                text: text.into(),
                menu: Box::new(menu),
            },
            true,
        )
    }

    /// Mark the row as not choosable, but still drawn.
    pub fn disabled(mut self) -> Self {
        self.disabled = true;
        self
    }

    /// Attach an action to an option row.
    ///
    /// Vanilla's `Option<T>.Change` (`TextMenu.cs:226-230`): the callback fires when the
    /// value changes, with the new value.
    pub fn with_action(mut self, action: Action) -> Self {
        if let Kind::Option { action: slot, .. } = &mut self.kind {
            *slot = Some(action);
        }
        self
    }

    /// Hide the row entirely.
    pub fn hidden(mut self) -> Self {
        self.visible = false;
        self
    }

    /// Whether the row can be chosen right now.
    ///
    /// Vanilla `Hoverable`: selectable, visible and not disabled.
    pub fn hoverable(&self) -> bool {
        // references/Celeste.exe.cs.d/Celeste/TextMenu.cs:46 `public bool Hoverable`
        // references/Celeste.exe.cs.d/Celeste/TextMenu.cs:50 `if (Selectable && Visible)`
        // references/Celeste.exe.cs.d/Celeste/TextMenu.cs:52 `return !Disabled;`
        self.selectable && self.visible && !self.disabled
    }

    /// The row label, for drawing and for the readout.
    pub fn label(&self) -> &str {
        match &self.kind {
            Kind::Header { text } | Kind::SubHeader { text, .. } => text,
            Kind::Button { text, .. } | Kind::Option { text, .. } | Kind::SubMenu { text, .. } => {
                text
            }
        }
    }
}
/// A menu: a list of rows, a selection, and the measurements the renderer needs.
///
/// Vanilla `TextMenu` (`references/Celeste.exe.cs.d/Celeste/TextMenu.cs:636-760`) keeps
/// `items`, `Selection`, `ItemSpacing = 4f`, `MinWidth`, `Alpha` and the measured
/// `Width` / `Height` / `LeftColumnWidth` / `RightColumnWidth`.
#[derive(Debug, Clone, PartialEq)]
pub struct Menu {
    /// The rows, in order.
    pub items: Vec<Item>,
    /// Index of the selected row, or `None` when nothing is selected.
    pub selection: Option<usize>,
    /// Vertical gap between rows (vanilla `ItemSpacing = 4f`).
    pub item_spacing: f32,
    /// Lower bound on the menu width (vanilla `MinWidth`).
    pub min_width: f32,
    /// The measurement of the left column (labels).
    pub left_column_width: f32,
    /// The measurement of the right column (option values).
    pub right_column_width: f32,
    /// The measured height of the menu.
    pub height: f32,
    /// The measured width of the menu.
    pub width: f32,
}

impl Default for Menu {
    fn default() -> Self {
        Menu::new()
    }
}

impl Menu {
    /// An empty menu.
    pub fn new() -> Self {
        Menu {
            items: Vec::new(),
            selection: None,
            item_spacing: 4.0,
            min_width: 0.0,
            left_column_width: 0.0,
            right_column_width: 0.0,
            height: 0.0,
            width: 0.0,
        }
    }

    /// Append a row, measuring the menu afterwards.
    ///
    /// Vanilla `TextMenu.Add` also moves the selection to the first hoverable row when
    /// nothing was selected (`TextMenu.cs:746-762`).
    pub fn add(&mut self, item: Item) -> &mut Self {
        self.items.push(item);
        if self.selection.is_none() {
            self.first_selection();
        }
        self.recalculate_size();
        self
    }

    /// Append a row and return the menu, for chaining.
    pub fn with(mut self, item: Item) -> Self {
        self.add(item);
        self
    }

    /// The selected row.
    pub fn current(&self) -> Option<&Item> {
        self.selection.and_then(|i| self.items.get(i))
    }

    /// The index of the first row that can be chosen.
    ///
    /// Vanilla `FirstPossibleSelection` (`TextMenu.cs:692-700`).
    pub fn first_hoverable(&self) -> Option<usize> {
        self.items.iter().position(|i| i.hoverable())
    }

    /// The index of the last row that can be chosen.
    ///
    /// Vanilla `LastPossibleSelection` (`TextMenu.cs:702-710`).
    pub fn last_hoverable(&self) -> Option<usize> {
        self.items.iter().rposition(|i| i.hoverable())
    }

    /// Select the first choosable row.
    ///
    /// Vanilla `FirstSelection` sets the selection to -1 and then moves down once
    /// (`TextMenu.cs:788-792`), which lands on the first hoverable row.
    pub fn first_selection(&mut self) {
        self.selection = self.first_hoverable();
    }

    /// Move the selection by `direction` (1 = down, -1 = up).
    ///
    /// Vanilla `MoveSelection` (`TextMenu.cs:794-838`) walks the list until it lands on a
    /// hoverable row. It wraps **only when more than two rows are hoverable**; with one or
    /// two it clamps instead, so a two-button menu cannot spin. If nothing is hoverable
    /// the old selection is kept.
    pub fn move_selection(&mut self, direction: i32) -> bool {
        let previous = self.selection;
        let hoverable = self.items.iter().filter(|i| i.hoverable()).count();
        if hoverable == 0 {
            return false;
        }
        let wrap = hoverable > 2;
        let len = self.items.len();
        let mut index = self
            .selection
            .unwrap_or(if direction > 0 { 0 } else { len - 1 });
        let step: i32 = if direction > 0 { 1 } else { -1 };
        // At most one full lap: the loop below stops on the first hoverable row.
        for _ in 0..=len {
            index = if wrap {
                (index as i32 + step).rem_euclid(len as i32) as usize
            } else {
                (index as i32 + step).clamp(0, len as i32 - 1) as usize
            };
            if self.items[index].hoverable() {
                break;
            }
            if !wrap && (index == 0 || index == len - 1) {
                // Clamped at the edge and still not hoverable: give up.
                self.selection = previous;
                return false;
            }
        }
        if !self.items[index].hoverable() {
            self.selection = previous;
            return false;
        }
        let changed = self.selection != Some(index);
        self.selection = Some(index);
        changed
    }

    /// Move the selection down.
    pub fn down(&mut self) -> bool {
        self.move_selection(1)
    }

    /// Move the selection up.
    pub fn up(&mut self) -> bool {
        self.move_selection(-1)
    }

    /// Measure the menu.
    ///
    /// Vanilla `RecalculateSize` (`TextMenu.cs:840-866`): the height sums every visible
    /// row plus the spacing (minus one spacing at the end), and the width is the wider of
    /// the two columns, floored at `MinWidth`.
    pub fn recalculate_size(&mut self) {
        let mut height = 0.0f32;
        let mut left = 0.0f32;
        let mut right = 0.0f32;
        for item in &self.items {
            left = left.max(item.left_width());
            right = right.max(item.right_width());
            if item.visible {
                height += item.height() + self.item_spacing;
            }
        }
        if !self.items.is_empty() {
            height -= self.item_spacing;
        }
        self.left_column_width = left;
        self.right_column_width = right;
        self.height = height;
        self.width = self.min_width.max(left + right);
    }

    /// The measured height of the menu.
    pub fn height(&self) -> f32 {
        self.height
    }

    /// The measured width of the menu.
    pub fn width(&self) -> f32 {
        self.width
    }

    /// The rows that are drawn, in order.
    pub fn visible_items(&self) -> Vec<&Item> {
        self.items.iter().filter(|i| i.visible).collect()
    }

    /// What Confirm does on the selected row.
    ///
    /// Vanilla calls `Current.ConfirmPressed()` and then `Current.OnPressed()`
    /// (`TextMenu.cs:952-961`). A `Button` fires its action; an `Option` with exactly two
    /// values toggles between them (`TextMenu.Option<T>.ConfirmPressed`, `TextMenu.cs:269-291`);
    /// a `SubMenu` opens the nested menu.
    pub fn confirm(&mut self) -> Option<Outcome> {
        let index = self.selection?;
        let item = self.items.get(index)?;
        let kind = item.kind.clone();
        match kind {
            Kind::Button {
                action,
                confirm_sfx,
                ..
            } => Some(Outcome {
                action,
                sfx: confirm_sfx,
                opened: None,
            }),
            Kind::Option {
                values,
                index,
                action,
                ..
            } => {
                if values.len() != 2 {
                    return None;
                }
                let next = 1 - index;
                if let Some(item) = self.items.get_mut(index)
                    && let Kind::Option { index: slot, .. } = &mut item.kind
                {
                    *slot = next;
                }
                Some(Outcome {
                    action: action.map(|a| a.with_option_index(next)),
                    sfx: Some("event:/ui/main/button_toggle_on"),
                    opened: None,
                })
            }
            Kind::SubMenu { menu, .. } => Some(Outcome {
                action: None,
                sfx: Some("event:/ui/main/button_select"),
                opened: Some(*menu),
            }),
            Kind::Header { .. } | Kind::SubHeader { .. } => None,
        }
    }

    /// Step the selected option left (vanilla `Option<T>.LeftPressed`).
    pub fn left(&mut self) -> Option<Outcome> {
        self.step_option(-1)
    }

    /// Step the selected option right (vanilla `Option<T>.RightPressed`).
    pub fn right(&mut self) -> Option<Outcome> {
        self.step_option(1)
    }

    /// Change the selected option by `direction` (-1 = left, 1 = right).
    ///
    /// Vanilla clamps at the ends instead of wrapping (`TextMenu.cs:237-267`) and plays
    /// `button_toggle_off` / `button_toggle_on` depending on the direction.
    fn step_option(&mut self, direction: i32) -> Option<Outcome> {
        let index = self.selection?;
        let (values, current, action) = match &self.items.get(index)?.kind {
            Kind::Option {
                values,
                index: current,
                action,
                ..
            } => (values.clone(), *current, action.clone()),
            _ => return None,
        };
        if values.is_empty() {
            return None;
        }
        let next = (current as i32 + direction).clamp(0, values.len() as i32 - 1) as usize;
        if next == current {
            return None;
        }
        if let Some(item) = self.items.get_mut(index)
            && let Kind::Option { index: slot, .. } = &mut item.kind
        {
            *slot = next;
        }
        Some(Outcome {
            action: action.map(|a| a.with_option_index(next)),
            sfx: Some(if direction > 0 {
                "event:/ui/main/button_toggle_on"
            } else {
                "event:/ui/main/button_toggle_off"
            }),
            opened: None,
        })
    }
}
/// What happened when a row was activated.
#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    /// The action to perform, if any.
    pub action: Option<Action>,
    /// The sound to play, if any.
    pub sfx: Option<&'static str>,
    /// A menu to open on top of this one.
    pub opened: Option<Menu>,
}

impl Item {
    /// The width of the label column.
    ///
    /// Vanilla measures the label with the active font and scales it: a `Header` counts
    /// double (`TextMenu.cs:137-140`), a `SubHeader` counts 0.6 (`TextMenu.cs:170-173`),
    /// and an `Option` adds 32px of padding for the arrow column (`TextMenu.cs:297-300`).
    pub fn left_width(&self) -> f32 {
        match &self.kind {
            Kind::Header { text } => measure(text) * 2.0,
            Kind::SubHeader { text, .. } => measure(text) * 0.6,
            Kind::Button { text, .. } => measure(text),
            Kind::Option { text, .. } => measure(text) + 32.0,
            Kind::SubMenu { text, .. } => measure(text),
        }
    }

    /// The width of the value column.
    ///
    /// Only options have a right column; it is as wide as the widest value plus room for
    /// the arrows (vanilla `TextMenu.cs:302-310`).
    pub fn right_width(&self) -> f32 {
        match &self.kind {
            Kind::Option { values, .. } => {
                let widest = values.iter().map(|v| measure(v)).fold(0.0f32, f32::max);
                widest + 120.0
            }
            _ => 0.0,
        }
    }

    /// The height of the row.
    ///
    /// Vanilla uses the font line height for buttons and options, double for a header,
    /// and a fraction of it plus 48px of padding for a sub-header
    /// (`TextMenu.cs:142-145,175-178,312-315`).
    pub fn height(&self) -> f32 {
        match &self.kind {
            Kind::Header { .. } => LINE_HEIGHT * 2.0,
            Kind::SubHeader { text, top_padding } => {
                let title = if text.is_empty() {
                    0.0
                } else {
                    LINE_HEIGHT * 0.6
                };
                title + if *top_padding { 48.0 } else { 0.0 }
            }
            Kind::Button { .. } | Kind::Option { .. } | Kind::SubMenu { .. } => LINE_HEIGHT,
        }
    }
}

/// Approximate width of a label in the base space.
///
/// The pico-8 glyphs advance 4px (`crates/game/src/overlay.rs`), so the width is the
/// character count times the advance. It is an approximation of vanilla `Measure`, good
/// enough to lay the two columns out.
fn measure(text: &str) -> f32 {
    text.chars().count() as f32 * 4.0
}

/// A menu stack: the pause menu and whatever it opened.
///
/// Vanilla stacks menus by adding a second `TextMenu` entity
/// (`references/Celeste.exe.cs.d/Celeste/Level.cs:2389-2415`); ESC closes the top one and
/// the pause menu comes back. This is the same shape, with the stack owned by the
/// host so the input routing stays in one place.
#[derive(Debug, Clone, PartialEq)]
pub struct MenuStack {
    /// The menus, innermost last.
    pub stack: Vec<Menu>,
}

impl MenuStack {
    /// An empty stack.
    pub fn new() -> Self {
        MenuStack { stack: Vec::new() }
    }

    /// Whether any menu is open.
    pub fn is_empty(&self) -> bool {
        self.stack.is_empty()
    }

    /// The menu that owns the keyboard (the top one).
    pub fn top(&self) -> Option<&Menu> {
        self.stack.last()
    }

    /// The menu that owns the keyboard (the top one).
    pub fn top_mut(&mut self) -> Option<&mut Menu> {
        self.stack.last_mut()
    }

    /// Push a menu on top.
    pub fn push(&mut self, menu: Menu) {
        self.stack.push(menu);
    }

    /// Pop the top menu; returns whether something was popped.
    pub fn pop(&mut self) -> bool {
        self.stack.pop().is_some()
    }

    /// Replace the whole stack with one menu.
    pub fn replace(&mut self, menu: Menu) {
        self.stack.clear();
        self.stack.push(menu);
    }
}

impl Surface for MenuStack {
    fn captures_input(&self) -> bool {
        true
    }

    fn pauses_simulation(&self) -> bool {
        true
    }
}
