//! Hands the redrawn icon movie to the title.
//!
//! The UI runtime asks one title function, through a pointer, for the address
//! of every movie it loads. [`install`] puts [`movie_address`] in that
//! pointer. The streaming store hands a movie over as an address in memory;
//! when that movie is the icon movie, a redrawn copy is kept. A movie that
//! later loads the icon movie by name is answered with the copy's address;
//! one that asks while the copy is still being drawn gets the original.
//! Nothing else about a request changes.

use std::cell::OnceCell;
use std::ffi::{CString, c_char, c_void};
use std::mem::offset_of;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use victory_formats::gfx;
use victory_loader::{LoadedImage, SlotError};

use super::{HookOffsets, Refusal, Style, font::Fonts};

/// The size of the buffer a string's text is read into: text of 511 bytes
/// and its NUL at most.
const TEXT_BUFFER_BYTES: usize = 512;
/// The largest movie copied: the icon movie is 28 KB (Series 1.0.2.1), and
/// a larger one costs a copy and a parse on the loading thread for nothing.
const LARGEST_MOVIE_BYTES: usize = 256 << 10;
/// The most distinct icon movies redrawn in one run; the title has one.
const MOST_DRAWN: usize = 8;
/// The most places in the store remembered at once; the oldest go first.
const MOST_STORED: usize = 64;
/// A UI runtime string is a pointer to a block, with flags in these bits
/// (seen in the strings the title passes, Series 1.0.2.1).
const STRING_FLAG_MASK: usize = 3;
/// Where the text starts in a string's block, after a size and a count
/// (seen there too).
const STRING_TEXT_OFFSET_BYTES: usize = 12;

/// A UI runtime string: a pointer to a block, with flags in its low bits.
#[repr(transparent)]
#[derive(Clone, Copy, Debug)]
struct UiString(usize);

/// The start of what the UI runtime passes to describe the movie it wants:
/// the kind of request and the movie's name. The parent's path follows, and
/// is not read.
#[repr(C)]
struct Location {
    kind: u32,
    name: UiString,
}

const _: () = assert!(offset_of!(Location, kind) == 0 && offset_of!(Location, name) == 8);

/// The requests the hook acts on, by the kind the record names (seen in the
/// title's requests while its first screen loads, Series 1.0.2.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Request {
    /// Kind 0: the streaming store has just read the movie into memory.
    HandedOver,
    /// Kind 3: a movie loads another movie by name.
    LoadedByAMovie,
}

impl TryFrom<u32> for Request {
    type Error = u32;

    fn try_from(kind: u32) -> Result<Self, u32> {
        match kind {
            0 => Ok(Self::HandedOver),
            3 => Ok(Self::LoadedByAMovie),
            other => Err(other),
        }
    }
}

type BuildAddress = unsafe extern "system" fn(*mut c_void, *mut UiString, *const Location);
type AssignString = unsafe extern "system" fn(*mut UiString, *const c_char);
type CreateCharacterInstance = unsafe extern "system" fn(
    *mut c_void,
    *mut c_void,
    *const c_void,
    *mut c_void,
    *const u32,
    i32,
) -> *mut c_void;
type SpriteDtor = unsafe extern "system" fn(*mut c_void, i32) -> *mut c_void;
type AdvanceFrame = unsafe extern "system" fn(*mut c_void, u8, f32);
type ExecuteFrame0 = unsafe extern "system" fn(*mut c_void);
type GotoFrame = unsafe extern "system" fn(*mut c_void, u32);
type SetPlayState = unsafe extern "system" fn(*mut c_void, u32);

/// The title's own functions, set once before the pointers are replaced.
struct Title {
    build_address: BuildAddress,
    assign_string: AssignString,
    create_character: Option<CreateCharacterInstance>,
    sprite_vtable: usize,
    sprite_dtor: Option<SpriteDtor>,
    advance_frame: Option<AdvanceFrame>,
    execute_frame0: Option<ExecuteFrame0>,
    goto_frame: Option<GotoFrame>,
    set_play_state: Option<SetPlayState>,
}

/// Verified `Scaleform::GFx::Sprite` & `SpriteDef` layout offsets (Series 1.0.2.1).
const SPRITE_AS_ROOT_OFFSET: usize = 0x20;
const AS_ROOT_MOVIE_IMPL_OFFSET: usize = 0x10;
const SPRITE_FLAGS_OFFSET: usize = 0x6a;
const SPRITE_MOVIE_DEF_OFFSET: usize = 0xb0;
const SPRITE_DEF_OFFSET: usize = 0x110;
const SPRITE_PLAY_STATE_OFFSET: usize = 0x118;
const SPRITE_CURRENT_FRAME_OFFSET: usize = 0x11c;
const SPRITE_DEF_MOVIE_DATA_OFFSET: usize = 0x20;
const SPRITE_DEF_FRAME_COUNT_OFFSET: usize = 0x30;
const MOVIE_DEF_BIND_DATA_OFFSET: usize = 0x60;
const BIND_DATA_MOVIE_DATA_OFFSET: usize = 0x18;
const MOVIE_DATA_LOAD_TASK_OFFSET: usize = 0x40;
const LOAD_TASK_URL_OFFSET: usize = 0x48;
/// Frame count of every 3-style prompt icon sprite (`0=Xbox, 1=PS, 2=KeyCaps`).
const AUTO_ICON_FRAMES: u32 = 3;

/// Lock-free positive/negative caches of `MovieDataDef*` pointers so checking
/// non-icon sprites costs ~2 instructions.
static ICON_MOVIE_DATA_DEFS: [AtomicUsize; 8] = [const { AtomicUsize::new(0) }; 8];
static OTHER_MOVIE_DATA_DEFS: [AtomicUsize; 64] = [const { AtomicUsize::new(0) }; 64];

/// Live 3-frame button icon sprites currently instantiated across all Scaleform
/// movies, paired with their owning `MovieImpl*` so each sprite is only
/// touched on its own movie's UI thread.
struct LiveSprite {
    sprite: usize,
    movie_impl: usize,
    last_frame: u32,
}

static LIVE_SPRITES: Mutex<Vec<LiveSprite>> = Mutex::new(Vec::new());
static LIVE_COUNT: AtomicUsize = AtomicUsize::new(0);
static LAST_SEEN_DEVICE: AtomicU8 = AtomicU8::new(u8::MAX);
static DIRTY_SPRITES: AtomicUsize = AtomicUsize::new(0);
static LOGGED_FIRST_REG: AtomicBool = AtomicBool::new(false);
static LOGGED_FIRST_SWAP: AtomicBool = AtomicBool::new(false);
static LOGGED_SKIPPED_SYNC: AtomicBool = AtomicBool::new(false);
static LOGGED_FIRST_ADV: AtomicBool = AtomicBool::new(false);
static LOGGED_FIRST_CREATE: AtomicBool = AtomicBool::new(false);
static LOGGED_SPRITE_URLS: AtomicU8 = AtomicU8::new(0);
static LOGGED_URL_DEFS: [AtomicUsize; 16] = [const { AtomicUsize::new(0) }; 16];

static TITLE: OnceLock<Title> = OnceLock::new();

/// What the icon movie is redrawn as, set once with the hook; key caps
/// until then.
static STYLE: OnceLock<Style> = OnceLock::new();

/// Whether a movie has been answered with a copy yet, so that the first
/// answer is logged.
static SERVED: AtomicBool = AtomicBool::new(false);

/// Warnings logged once each, however often their cause comes back.
#[derive(Clone, Copy, Debug)]
enum Warning {
    Unreadable,
    NothingDrawn,
    TooManyMovies,
}

static WARNED: AtomicU8 = AtomicU8::new(0);

fn warn_once(warning: Warning) {
    let bit = 1 << warning as u8;
    if WARNED.fetch_or(bit, Ordering::Relaxed) & bit == 0 {
        tracing::warn!(
            ?warning,
            "prompts: the icon movie keeps its gamepad pictures"
        );
    }
}

/// A movie the store handed over and our redrawn copy of it.
struct Drawn {
    original: Box<[u8]>,
    redrawn: &'static [u8],
}

/// Where the store keeps a movie we have a redrawn copy of.
struct Stored {
    tag: String,
    address: usize,
    len: usize,
    redrawn: &'static [u8],
}

/// The redrawn movies, one per distinct original; icon movies that could
/// not be redrawn; and where the store keeps each original. A redrawn movie
/// is never freed: the title may read it for as long as it runs.
struct Kept {
    drawn: Vec<Drawn>,
    refused: Vec<Box<[u8]>>,
    stored: Vec<Stored>,
}

/// Held only to look up or change an entry: never across a call into the
/// title, a redraw or a log line.
static KEPT: Mutex<Kept> = Mutex::new(Kept {
    drawn: Vec::new(),
    refused: Vec::new(),
    stored: Vec::new(),
});

fn kept() -> MutexGuard<'static, Kept> {
    KEPT.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Why the hook was not placed.
#[derive(Debug, thiserror::Error)]
pub enum Refused {
    #[error("the pointer does not lead to code of the image")]
    NotATitlePointer,
    #[error("the hook is already placed")]
    AlreadyPlaced,
    #[error(transparent)]
    Slot(#[from] SlotError),
}

/// Replaces the title's movie address pointer with [`movie_address`], which
/// answers with the icon movie redrawn in `style`. The pointer is read and
/// checked, and the title's functions kept, before it is written.
///
/// # Safety
///
/// `image` is the mapped and bound image of the build `offsets` belong to,
/// and no title thread runs yet.
pub unsafe fn install(
    image: &LoadedImage,
    offsets: HookOffsets,
    style: Style,
) -> Result<(), Refused> {
    let assign_string = image.code_address(offsets.string_assign.0)?;
    let slot = offsets.movie_address_builder.0;
    // SAFETY: no title thread runs, per the caller.
    let build_address = unsafe { image.read_pointer(slot) }?;
    let builder_offset = build_address
        .checked_sub(image.base())
        .and_then(|offset| u32::try_from(offset).ok())
        .ok_or(Refused::NotATitlePointer)?;
    if image.code_address(builder_offset).is_err() {
        return Err(Refused::NotATitlePointer);
    }

    let read_code_slot = |slot: u32| -> Result<usize, Refused> {
        // SAFETY: no title thread runs, per the caller.
        let addr = unsafe { image.read_pointer(slot) }?;
        let offset = addr
            .checked_sub(image.base())
            .and_then(|offset| u32::try_from(offset).ok())
            .ok_or(Refused::NotATitlePointer)?;
        if image.code_address(offset).is_err() {
            return Err(Refused::NotATitlePointer);
        }
        Ok(addr)
    };

    let (create_character, sprite_vtable, sprite_dtor, advance_frame, execute_frame0, goto_frame, set_play_state) =
        if style == Style::Auto {
            let create_addr = read_code_slot(offsets.create_character_instance.0)?;
            let dtor_addr = read_code_slot(offsets.sprite_dtor.0)?;
            let adv_addr = read_code_slot(offsets.sprite_advance_frame.0)?;
            let f0_addr = read_code_slot(offsets.sprite_execute_frame0.0)?;
            let goto_addr = image.code_address(offsets.sprite_goto_frame.0)?;
            let play_addr = image.code_address(offsets.sprite_set_play_state.0)?;
            let vtable_addr = image.base().wrapping_add(offsets.sprite_dtor.0 as usize);
            // SAFETY: all addresses were verified inside the image's code sections
            // and match the Scaleform `AS3Support` / `GFx::Sprite` Win64 ABI.
            unsafe {
                (
                    Some(std::mem::transmute::<usize, CreateCharacterInstance>(create_addr)),
                    vtable_addr,
                    Some(std::mem::transmute::<usize, SpriteDtor>(dtor_addr)),
                    Some(std::mem::transmute::<usize, AdvanceFrame>(adv_addr)),
                    Some(std::mem::transmute::<usize, ExecuteFrame0>(f0_addr)),
                    Some(std::mem::transmute::<usize, GotoFrame>(goto_addr)),
                    Some(std::mem::transmute::<usize, SetPlayState>(play_addr)),
                )
            }
        } else {
            (None, 0, None, None, None, None, None)
        };

    // SAFETY: both addresses are code of the build the offsets belong to,
    // checked to lie in its code sections, and the types are those
    // functions' arguments.
    let title = unsafe {
        Title {
            build_address: std::mem::transmute::<usize, BuildAddress>(build_address),
            assign_string: std::mem::transmute::<usize, AssignString>(assign_string),
            create_character,
            sprite_vtable,
            sprite_dtor,
            advance_frame,
            execute_frame0,
            goto_frame,
            set_play_state,
        }
    };
    TITLE.set(title).map_err(|_| Refused::AlreadyPlaced)?;
    STYLE.set(style).map_err(|_| Refused::AlreadyPlaced)?;
    let hook: BuildAddress = movie_address;
    // SAFETY: no title thread runs, per the caller.
    unsafe { image.write_pointer(slot, hook as usize) }?;
    if style == Style::Auto {
        let create_hook: CreateCharacterInstance = create_character_instance_hook;
        let dtor_hook: SpriteDtor = sprite_dtor_hook;
        let adv_hook: AdvanceFrame = sprite_advance_frame;
        let f0_hook: ExecuteFrame0 = sprite_execute_frame0;
        // SAFETY: no title thread runs, per the caller.
        unsafe {
            image.write_pointer(offsets.create_character_instance.0, create_hook as usize)?;
            image.write_pointer(offsets.sprite_dtor.0, dtor_hook as usize)?;
            image.write_pointer(offsets.sprite_advance_frame.0, adv_hook as usize)?;
            image.write_pointer(offsets.sprite_execute_frame0.0, f0_hook as usize)?;
        }
    }
    Ok(())
}

/// A movie in memory, as the title's address text names it:
/// `memory:$<address, hex>,<length>,<number>:<tag>`.
#[derive(Debug, PartialEq, Eq)]
struct InMemory<'a> {
    address: usize,
    len: usize,
    tag: &'a str,
}

impl<'a> InMemory<'a> {
    /// `None` when the text names no movie, or one shorter than a movie's
    /// header or larger than this module copies.
    fn parse(text: &'a str) -> Option<Self> {
        let (fields, tag) = text.strip_prefix("memory:$")?.split_once(':')?;
        let mut fields = fields.split(',');
        let address = usize::from_str_radix(fields.next()?, 16).ok()?;
        let len: usize = fields.next()?.parse().ok()?;
        (address != 0 && (gfx::HEADER_BYTES..=LARGEST_MOVIE_BYTES).contains(&len)).then_some(Self {
            address,
            len,
            tag,
        })
    }
}

/// The address text for one of our movies, tagged with the name the movie
/// was asked for by. With the store's own tag in the text instead, the
/// title's screen stayed black (Series 1.0.2.1, measured).
fn address_text(movie: &[u8], name: &str) -> Option<CString> {
    CString::new(format!(
        "memory:${:016X},{},0:victory:{name}",
        movie.as_ptr().addr(),
        movie.len()
    ))
    .ok()
}

/// The text of a UI runtime string, read into a buffer of our own.
struct UiText {
    bytes: [u8; TEXT_BUFFER_BYTES],
    len: usize,
}

impl UiText {
    fn as_str(&self) -> &str {
        self.bytes
            .get(..self.len)
            .and_then(|text| std::str::from_utf8(text).ok())
            .unwrap_or_default()
    }

    /// The text of `string`. `None` when it is empty, does not fit the
    /// buffer with its NUL, or is not UTF-8.
    ///
    /// # Safety
    ///
    /// `string` is a live UI runtime string that no other thread changes.
    unsafe fn read(string: UiString) -> Option<Self> {
        let block = string.0 & !STRING_FLAG_MASK;
        if block == 0 {
            return None;
        }
        let from = block.checked_add(STRING_TEXT_OFFSET_BYTES)? as *const u8;
        let mut text = Self {
            bytes: [0; TEXT_BUFFER_BYTES],
            len: 0,
        };
        for at in 0..TEXT_BUFFER_BYTES {
            // SAFETY: the text ends in a NUL, and the read stops at it.
            let byte = unsafe { from.add(at).read() };
            if byte == 0 {
                text.len = at;
                let valid = std::str::from_utf8(text.bytes.get(..at)?).is_ok();
                return (valid && at > 0).then_some(text);
            }
            *text.bytes.get_mut(at)? = byte;
        }
        None
    }
}

/// A copy of the movie at `memory`; `None` when its header does not name
/// an uncompressed movie of that length.
///
/// # Safety
///
/// `memory` names bytes the title holds readable for this call.
unsafe fn copy_of(memory: &InMemory) -> Option<Box<[u8]>> {
    let from = memory.address as *const u8;
    // SAFETY: the first bytes of the ones the title names; `InMemory`
    // names at least a header's worth.
    let header = unsafe { from.cast::<[u8; gfx::HEADER_BYTES]>().read_unaligned() };
    if !gfx::names_movie(&header, memory.len) {
        return None;
    }
    let mut copy = Vec::with_capacity(memory.len);
    // SAFETY: the title names these bytes, and the copy has room for them;
    // they are copied, since the store reuses its buffer.
    unsafe {
        from.copy_to_nonoverlapping(copy.as_mut_ptr(), memory.len);
        copy.set_len(memory.len);
    }
    Some(copy.into_boxed_slice())
}

/// The redrawn copy of `original`, drawn once for each distinct original.
/// `None` when it is not the icon movie or cannot be drawn; an icon movie
/// that cannot be drawn is remembered, and not tried again.
fn redrawn(original: Box<[u8]>) -> Option<&'static [u8]> {
    let drawn_before = |kept: &Kept| {
        kept.drawn
            .iter()
            .find(|drawn| drawn.original == original)
            .map(|drawn| drawn.redrawn)
    };
    {
        let kept = kept();
        if let Some(redrawn) = drawn_before(&kept) {
            return Some(redrawn);
        }
        if kept.refused.contains(&original) {
            return None;
        }
        if kept.drawn.len() >= MOST_DRAWN {
            drop(kept);
            warn_once(Warning::TooManyMovies);
            return None;
        }
    }
    let fonts = OnceCell::new();
    let glyph = |character| fonts.get_or_init(Fonts::open).glyph(character);
    let style = STYLE.get().copied().unwrap_or(Style::KeyCaps);
    let warning = match style.redraw(&original, &glyph) {
        Ok(drawn) => {
            let drawn = drawn.into_boxed_slice();
            let mut kept = kept();
            if let Some(redrawn) = drawn_before(&kept) {
                return Some(redrawn);
            }
            let redrawn: &'static [u8] = Box::leak(drawn);
            kept.drawn.push(Drawn { original, redrawn });
            drop(kept);
            match style {
                Style::KeyCaps => tracing::info!(
                    bytes = redrawn.len(),
                    "prompts: key caps drawn into the icon movie"
                ),
                Style::PlayStation => tracing::info!(
                    bytes = redrawn.len(),
                    "prompts: PlayStation symbols drawn into the icon movie"
                ),
                Style::Auto => tracing::info!(
                    bytes = redrawn.len(),
                    "prompts: dynamic 3-style (Xbox/PS/KBM) icon movie built"
                ),
            }
            return Some(redrawn);
        }
        Err(Refusal::NotIconMovie) => return None,
        Err(Refusal::Unreadable) => Warning::Unreadable,
        Err(Refusal::NothingDrawn) => Warning::NothingDrawn,
    };
    let mut kept = kept();
    if kept.refused.len() < MOST_DRAWN && !kept.refused.contains(&original) {
        kept.refused.push(original);
    }
    drop(kept);
    warn_once(warning);
    None
}

/// Keeps a redrawn copy of the movie at `memory` when it is the icon movie,
/// and forgets what the store kept under its tag before.
///
/// # Safety
///
/// `memory` names bytes the title holds readable for this call.
unsafe fn keep(memory: &InMemory) {
    // SAFETY: forwarded from the caller.
    let redrawn = unsafe { copy_of(memory) }.and_then(redrawn);
    let mut kept = kept();
    kept.stored.retain(|stored| stored.tag != memory.tag);
    let Some(redrawn) = redrawn else {
        return;
    };
    if kept.stored.len() >= MOST_STORED {
        kept.stored.remove(0);
    }
    kept.stored.push(Stored {
        tag: memory.tag.to_owned(),
        address: memory.address,
        len: memory.len,
        redrawn,
    });
}

/// The redrawn copy of the movie the store keeps at `memory`.
fn served(memory: &InMemory) -> Option<&'static [u8]> {
    kept()
        .stored
        .iter()
        .find(|stored| {
            stored.tag == memory.tag && stored.address == memory.address && stored.len == memory.len
        })
        .map(|stored| stored.redrawn)
}

/// Answers a movie that loads the icon movie by name with our copy.
fn serve(title: &Title, out: *mut UiString, name: UiString, memory: &InMemory) {
    let Some(movie) = served(memory) else {
        return;
    };
    // SAFETY: the name in the caller's record, owned by the caller.
    let Some(text) =
        unsafe { UiText::read(name) }.and_then(|name| address_text(movie, name.as_str()))
    else {
        return;
    };
    // SAFETY: the title's own string assignment on the answer string, the
    // way the title's function has just assigned it; the text is copied.
    unsafe { (title.assign_string)(out, text.as_ptr()) };
    if !SERVED.swap(true, Ordering::Relaxed) {
        match STYLE.get().copied().unwrap_or(Style::KeyCaps) {
            Style::KeyCaps => {
                tracing::info!("prompts: the title loads the icon movie with key caps");
            }
            Style::PlayStation => {
                tracing::info!("prompts: the title loads the icon movie with PlayStation symbols");
            }
            Style::Auto => {
                tracing::info!("prompts: the title loads the dynamic auto-switching icon movie");
            }
        }
    }
}

/// The title's movie address function, with the icon movie's address
/// replaced by our copy's.
///
/// The UI runtime calls it from any thread that loads a movie. It takes the
/// [`KEPT`] lock to look up or change an entry, and redraws a movie the
/// store hands over outside it.
extern "system" fn movie_address(this: *mut c_void, out: *mut UiString, location: *const Location) {
    let Some(title) = TITLE.get() else {
        return;
    };
    // SAFETY: the title's own function with the title's own arguments.
    unsafe { (title.build_address)(this, out, location) };
    if out.is_null() || location.is_null() {
        return;
    }
    // SAFETY: the caller's record and its answer string, which the caller
    // owns for this call.
    let (Location { kind, name }, answer) =
        unsafe { (location.read_unaligned(), out.read_unaligned()) };
    let Ok(request) = Request::try_from(kind) else {
        return;
    };
    // SAFETY: the answer the title has just assigned, owned by the caller.
    let Some(answer) = (unsafe { UiText::read(answer) }) else {
        return;
    };
    let Some(memory) = InMemory::parse(answer.as_str()) else {
        return;
    };
    match request {
        // SAFETY: the store has just read the movie into the bytes it names.
        Request::HandedOver => unsafe { keep(&memory) },
        Request::LoadedByAMovie => serve(title, out, name, &memory),
    }
}

/// Inserts `val` into a small lock-free fixed-size address cache if space remains.
fn cache_insert(slots: &[AtomicUsize], val: usize) {
    for slot in slots {
        let cur = slot.load(Ordering::Relaxed);
        if cur == val {
            return;
        }
        if cur == 0
            && slot
                .compare_exchange(0, val, Ordering::Release, Ordering::Relaxed)
                .is_ok()
        {
            return;
        }
    }
}

/// Checks whether a `MovieDataDef*` carries our `":victory:"` file URL.
///
/// # Safety
///
/// `movie_data` is a live `Scaleform::GFx::MovieDataDef*` obtained from a live
/// `GFx::SpriteDef` or `GFx::MovieDefImpl` on the UI thread.
unsafe fn movie_data_is_ours(movie_data: usize) -> bool {
    if movie_data < 0x10000 {
        return false;
    }
    for slot in &ICON_MOVIE_DATA_DEFS {
        let cached = slot.load(Ordering::Acquire);
        if cached == movie_data {
            return true;
        }
        if cached == 0 {
            break;
        }
    }
    for slot in &OTHER_MOVIE_DATA_DEFS {
        let cached = slot.load(Ordering::Acquire);
        if cached == movie_data {
            return false;
        }
        if cached == 0 {
            break;
        }
    }
    // SAFETY: verified `MovieDataDef (+0x40) -> LoadTaskData (+0x48) -> FileURL (UiString)`.
    let is_ours = unsafe {
        let load_task = *(movie_data.wrapping_add(MOVIE_DATA_LOAD_TASK_OFFSET) as *const usize);
        if load_task < 0x10000 {
            false
        } else {
            let url = *(load_task.wrapping_add(LOAD_TASK_URL_OFFSET) as *const UiString);
            UiText::read(url).is_some_and(|t| t.as_str().contains(":victory:"))
        }
    };
    if is_ours {
        cache_insert(&ICON_MOVIE_DATA_DEFS, movie_data);
    } else {
        cache_insert(&OTHER_MOVIE_DATA_DEFS, movie_data);
    }
    is_ours
}

/// Checks whether `sprite` is one of our 3-frame auto-switching icon sprites.
///
/// Uses `SpriteDef::pMovieDef` (`pDef + 0x20`) rather than `Sprite::pDefImpl`
/// (`sprite + 0xb0`) so icons imported into HUD / Pause / Instructional movies
/// still resolve back to our `":victory:"` icon movie's `MovieDataDef*`.
///
/// # Safety
///
/// `sprite` is a live, non-null `Scaleform::GFx::Sprite*` on the UI thread.
unsafe fn is_our_icon_sprite(sprite: *mut c_void) -> bool {
    let base = sprite.addr();
    // SAFETY: `Sprite::pDef` (`SpriteDef*`) at `+0x110`.
    let p_def = unsafe { *(base.wrapping_add(SPRITE_DEF_OFFSET) as *const usize) };
    if p_def < 0x10000 {
        return false;
    }
    // Fast reject: 99%+ of sprites do not have exactly 3 frames.
    // SAFETY: `SpriteDef::FrameCount` (`u32`) at `+0x30`.
    let frames = unsafe { *(p_def.wrapping_add(SPRITE_DEF_FRAME_COUNT_OFFSET) as *const u32) };
    if frames != AUTO_ICON_FRAMES {
        return false;
    }
    // Primary check: `SpriteDef::pMovieDef` (`MovieDataDef*`) at `pDef + 0x20`.
    // SAFETY: `SpriteDef` layout verified in `FUN_1417b3f90` / `FUN_1417b3ed0`.
    let movie_data = unsafe { *(p_def.wrapping_add(SPRITE_DEF_MOVIE_DATA_OFFSET) as *const usize) };
    if unsafe { movie_data_is_ours(movie_data) } {
        return true;
    }
    // Fallback check via `Sprite::pDefImpl` (`+0xb0`) -> `BindTaskData (+0x60)` -> `MovieDataDef (+0x18)`.
    // SAFETY: verified in `FUN_145938750` / `FUN_145938a40`.
    let movie_def = unsafe { *(base.wrapping_add(SPRITE_MOVIE_DEF_OFFSET) as *const usize) };
    if movie_def >= 0x10000 {
        let bind_data = unsafe { *(movie_def.wrapping_add(MOVIE_DEF_BIND_DATA_OFFSET) as *const usize) };
        if bind_data >= 0x10000 {
            let def_movie_data =
                unsafe { *(bind_data.wrapping_add(BIND_DATA_MOVIE_DATA_OFFSET) as *const usize) };
            if unsafe { movie_data_is_ours(def_movie_data) } {
                return true;
            }
        }
    }
    false
}

/// Returns the owning `MovieImpl*` of `sprite`, or `0` if unavailable.
///
/// # Safety
///
/// `sprite` is a live, non-null `Scaleform::GFx::Sprite*`.
unsafe fn sprite_movie_impl(sprite: *mut c_void) -> usize {
    let base = sprite.addr();
    // SAFETY: `Sprite::pASRoot` at `+0x20`, `ASRoot::pMovieImpl` at `+0x10`.
    let as_root = unsafe { *(base.wrapping_add(SPRITE_AS_ROOT_OFFSET) as *const usize) };
    if as_root < 0x10000 {
        return 0;
    }
    unsafe { *(as_root.wrapping_add(AS_ROOT_MOVIE_IMPL_OFFSET) as *const usize) }
}

/// Switches `sprite` to frame `want` (`0=Xbox, 1=PS, 2=KeyCaps`) if it is
/// initialized and not unloaded. Returns `true` when `sprite` is now on `want`.
///
/// # Safety
///
/// `sprite` is a live icon `GFx::Sprite*` on its owning `MovieImpl`'s thread.
unsafe fn sync_icon_sprite(sprite: *mut c_void, want: u32, title: &Title) -> bool {
    let Some(goto_frame) = title.goto_frame else {
        return false;
    };
    let base = sprite.addr();
    // SAFETY: reading initialized/unloaded flags (`+0x6a`).
    let flags = unsafe { *(base.wrapping_add(SPRITE_FLAGS_OFFSET) as *const u16) };
    let initialized = (flags & (1 << 11)) != 0;
    let unloaded = (flags & (1 << 12)) != 0;
    // SAFETY: `Depth` (`i32`) at `sprite + 0x2c`; `GotoFrame` requires `depth > -2`.
    let depth = unsafe { *(base.wrapping_add(0x2c) as *const i32) };
    if !initialized || unloaded || depth < -1 {
        if !LOGGED_SKIPPED_SYNC.swap(true, Ordering::Relaxed) {
            let cur = unsafe { *(base.wrapping_add(SPRITE_CURRENT_FRAME_OFFSET) as *const u32) };
            tracing::info!(
                flags = format_args!("{flags:#06x}"),
                depth,
                cur,
                want,
                "prompts: waiting for live icon sprite initialization before frame sync"
            );
        }
        return false;
    }
    // SAFETY: `CurrentFrame` (`u32`) at `sprite + 0x11c`.
    let cur = unsafe { *(base.wrapping_add(SPRITE_CURRENT_FRAME_OFFSET) as *const u32) };
    if cur != want {
        // SAFETY: calling verified `GFx::Sprite::GotoFrame` on UI thread.
        unsafe { goto_frame(sprite, want) };
        if !LOGGED_FIRST_SWAP.swap(true, Ordering::Relaxed) {
            // SAFETY: reading back `CurrentFrame` after `GotoFrame`.
            let after = unsafe { *(base.wrapping_add(SPRITE_CURRENT_FRAME_OFFSET) as *const u32) };
            tracing::info!(
                from = cur,
                to = want,
                after,
                "prompts: live icon sprite switched frame"
            );
        }
    }
    // `GotoFrame` sets `PlayState = 1 (Stopped)`; restore `0 (Playing)` via
    // `SetPlayState` so Scaleform keeps the sprite in `pPlayListOptHead`.
    // SAFETY: `PlayState` (`u32`) at `sprite + 0x118`.
    let play_state = unsafe { *(base.wrapping_add(SPRITE_PLAY_STATE_OFFSET) as *const u32) };
    if play_state != 0 {
        if let Some(set_play_state) = title.set_play_state {
            // SAFETY: calling verified `GFx::Sprite::SetPlayState` on UI thread.
            unsafe { set_play_state(sprite, 0) };
        } else {
            // SAFETY: fallback direct write to `PlayState`.
            unsafe { *(base.wrapping_add(SPRITE_PLAY_STATE_OFFSET) as *mut u32) = 0 };
        }
    }
    true
}

/// Sweeps any live icon sprites owned by `movie_impl` whose displayed frame
/// does not match `want`. Runs strictly on `movie_impl`'s UI thread during
/// `MovieImpl::Advance`.
unsafe fn sweep_movie_icons(movie_impl: usize, want: u32, title: &Title) {
    if movie_impl < 0x10000 {
        return;
    }
    let targets: Vec<usize> = {
        let live = LIVE_SPRITES.lock().unwrap_or_else(PoisonError::into_inner);
        live.iter()
            .filter(|e| e.movie_impl == movie_impl && e.last_frame != want)
            .map(|e| e.sprite)
            .collect()
    };
    if targets.is_empty() {
        return;
    }
    let mut synced_ptrs: Vec<usize> = Vec::with_capacity(targets.len());
    for addr in targets {
        // SAFETY: every address in `LIVE_SPRITES` is registered on `ExecuteFrame0Events`
        // and removed before free in `sprite_dtor_hook`, and belongs to `movie_impl`
        // currently advancing on this thread.
        if unsafe { sync_icon_sprite(addr as *mut c_void, want, title) } {
            synced_ptrs.push(addr);
        }
    }
    let mut live = LIVE_SPRITES.lock().unwrap_or_else(PoisonError::into_inner);
    for entry in live.iter_mut() {
        if synced_ptrs.contains(&entry.sprite) {
            entry.last_frame = want;
        }
    }
    let remaining = live.iter().filter(|e| e.last_frame != want).count();
    DIRTY_SPRITES.store(remaining, Ordering::Release);
}

/// `AS3Support::CreateCharacterInstance` vtable hook (`+0x20`, `0x663_4c40`):
/// the single construction path for every AS3 `GFx::Sprite` / `MovieClip` in
/// the title. Registers every newly instantiated 3-frame button icon sprite so
/// [`sprite_advance_frame`] keeps it synced to [`victory_core::pad::active_device`].
extern "system" fn create_character_instance_hook(
    this: *mut c_void,
    movie_impl: *mut c_void,
    create_info: *const c_void,
    parent: *mut c_void,
    rid: *const u32,
    kind: i32,
) -> *mut c_void {
    let Some(title) = TITLE.get() else {
        return std::ptr::null_mut();
    };
    let Some(orig) = title.create_character else {
        return std::ptr::null_mut();
    };
    // SAFETY: forward directly to `AS3Support::CreateCharacterInstance`.
    let obj = unsafe { orig(this, movie_impl, create_info, parent, rid, kind) };
    if !obj.is_null() && title.sprite_vtable != 0 {
        // Check vtable first so Shapes/TextFields/Buttons are rejected in 1 load.
        // SAFETY: `obj` is a freshly constructed polymorphic `DisplayObjectBase*`.
        let vtable = unsafe { *(obj as *const usize) };
        if !LOGGED_FIRST_CREATE.swap(true, Ordering::Relaxed) {
            tracing::info!(
                kind,
                vtable = format_args!("{vtable:#x}"),
                expected_sprite_vtable = format_args!("{:#x}", title.sprite_vtable),
                "prompts: CreateCharacterInstance hook active"
            );
        }
        if vtable == title.sprite_vtable {
            // One-time diagnostic for distinct `MovieDataDef`s creating sprites.
            {
                let base = obj.addr();
                let p_def = unsafe { *(base.wrapping_add(SPRITE_DEF_OFFSET) as *const usize) };
                if p_def >= 0x10000 {
                    let movie_data =
                        unsafe { *(p_def.wrapping_add(SPRITE_DEF_MOVIE_DATA_OFFSET) as *const usize) };
                    let already = LOGGED_URL_DEFS
                        .iter()
                        .any(|s| s.load(Ordering::Relaxed) == movie_data);
                    if movie_data >= 0x10000 && !already && LOGGED_SPRITE_URLS.load(Ordering::Relaxed) < 16 {
                        cache_insert(&LOGGED_URL_DEFS, movie_data);
                        let n = LOGGED_SPRITE_URLS.fetch_add(1, Ordering::Relaxed);
                        if n < 16 {
                            let frames = unsafe {
                                *(p_def.wrapping_add(SPRITE_DEF_FRAME_COUNT_OFFSET) as *const u32)
                            };
                            let load_task = unsafe {
                                *(movie_data.wrapping_add(MOVIE_DATA_LOAD_TASK_OFFSET)
                                    as *const usize)
                            };
                            let url_str = if load_task >= 0x10000 {
                                let url = unsafe {
                                    *(load_task.wrapping_add(LOAD_TASK_URL_OFFSET)
                                        as *const UiString)
                                };
                                unsafe { UiText::read(url) }
                                    .map(|t| t.as_str().to_owned())
                                    .unwrap_or_else(|| "<unreadable>".to_owned())
                            } else {
                                "<null-load-task>".to_owned()
                            };
                            tracing::info!(
                                kind,
                                frames,
                                url = %url_str,
                                "prompts: saw GFx::Sprite movie"
                            );
                        }
                    }
                }
            }
            if unsafe { is_our_icon_sprite(obj) } {
                let addr = obj.addr();
                let movie_addr = movie_impl.addr();
                if !LOGGED_FIRST_REG.swap(true, Ordering::Relaxed) {
                    let flags = unsafe { *(addr.wrapping_add(SPRITE_FLAGS_OFFSET) as *const u16) };
                    let depth = unsafe { *(addr.wrapping_add(0x2c) as *const i32) };
                    let cur =
                        unsafe { *(addr.wrapping_add(SPRITE_CURRENT_FRAME_OFFSET) as *const u32) };
                    let want = victory_core::pad::active_device() as u32;
                    tracing::info!(
                        kind,
                        flags = format_args!("{flags:#06x}"),
                        depth,
                        cur,
                        want,
                        movie_impl = format_args!("{movie_addr:#x}"),
                        "prompts: registered first live 3-frame icon sprite via CreateCharacterInstance"
                    );
                }
                let mut live = LIVE_SPRITES.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some(existing) = live.iter_mut().find(|e| e.sprite == addr) {
                    existing.movie_impl = movie_addr;
                    existing.last_frame = u32::MAX;
                } else {
                    live.push(LiveSprite {
                        sprite: addr,
                        movie_impl: movie_addr,
                        last_frame: u32::MAX,
                    });
                }
                LIVE_COUNT.store(live.len(), Ordering::Release);
                DIRTY_SPRITES.fetch_add(1, Ordering::Release);
            }
        }
    }
    obj
}

/// `GFx::Sprite::ExecuteFrame0Events` vtable hook (`+0x390`): registers every
/// newly instantiated 3-frame button icon sprite and immediately switches it
/// to the active input device's frame.
extern "system" fn sprite_execute_frame0(sprite: *mut c_void) {
    let Some(title) = TITLE.get() else {
        return;
    };
    let Some(orig) = title.execute_frame0 else {
        return;
    };
    // SAFETY: forward to the title's original `ExecuteFrame0Events` first so
    // frame 0 display list entries and render nodes are created.
    unsafe { orig(sprite) };
    if sprite.is_null() {
        return;
    }
    // SAFETY: `sprite` is a live `GFx::Sprite*` on the UI thread.
    if !unsafe { is_our_icon_sprite(sprite) } {
        return;
    }
    let want = victory_core::pad::active_device() as u32;
    // SAFETY: `sprite` is live on its owning `MovieImpl`'s thread.
    let movie_impl = unsafe { sprite_movie_impl(sprite) };
    let synced = unsafe { sync_icon_sprite(sprite, want, title) };
    if !LOGGED_FIRST_REG.swap(true, Ordering::Relaxed) {
        let base = sprite.addr();
        // SAFETY: diagnostic reads on the live sprite.
        let flags = unsafe { *(base.wrapping_add(SPRITE_FLAGS_OFFSET) as *const u16) };
        let cur = unsafe { *(base.wrapping_add(SPRITE_CURRENT_FRAME_OFFSET) as *const u32) };
        tracing::info!(
            flags = format_args!("{flags:#06x}"),
            cur,
            want,
            synced,
            movie_impl = format_args!("{movie_impl:#x}"),
            "prompts: registered first live 3-frame icon sprite"
        );
    }
    let addr = sprite.addr();
    let last_frame = if synced { want } else { u32::MAX };
    let mut live = LIVE_SPRITES.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(existing) = live.iter_mut().find(|e| e.sprite == addr) {
        existing.movie_impl = movie_impl;
        existing.last_frame = last_frame;
    } else {
        live.push(LiveSprite {
            sprite: addr,
            movie_impl,
            last_frame,
        });
    }
    LIVE_COUNT.store(live.len(), Ordering::Release);
    if !synced {
        DIRTY_SPRITES.fetch_add(1, Ordering::Release);
    }
}

/// `GFx::Sprite::~Sprite` deleting destructor vtable hook (`+0x000`): unregisters
/// destroyed icon sprites from [`LIVE_SPRITES`] before memory is freed.
extern "system" fn sprite_dtor_hook(sprite: *mut c_void, flags: i32) -> *mut c_void {
    if !sprite.is_null() && LIVE_COUNT.load(Ordering::Acquire) > 0 {
        // SAFETY: `orig_dtor` has not run yet so `sprite` and its `pDef` are still intact.
        if unsafe { is_our_icon_sprite(sprite) } {
            let addr = sprite.addr();
            let mut live = LIVE_SPRITES.lock().unwrap_or_else(PoisonError::into_inner);
            live.retain(|e| e.sprite != addr);
            LIVE_COUNT.store(live.len(), Ordering::Release);
        }
    }
    let Some(title) = TITLE.get() else {
        return sprite;
    };
    let Some(orig_dtor) = title.sprite_dtor else {
        return sprite;
    };
    // SAFETY: forwarding to the title's original `GFx::Sprite::~Sprite`.
    unsafe { orig_dtor(sprite, flags) }
}

/// `GFx::Sprite::AdvanceFrame` vtable hook for `Style::Auto`: keeps every live
/// 3-frame button icon sprite locked to the frame matching
/// [`victory_core::pad::active_device`] (`0 = Xbox`, `1 = PlayStation`,
/// `2 = KeyboardMouse`), switching instantaneously mid-game whenever the user
/// touches a different device — including sprites stopped by ActionScript or
/// embedded inside `<IMG SRC>` text fields.
extern "system" fn sprite_advance_frame(sprite: *mut c_void, next_frame: u8, frame_pos: f32) {
    let Some(title) = TITLE.get() else {
        return;
    };
    let Some(orig_advance) = title.advance_frame else {
        return;
    };
    if !sprite.is_null() {
        if !LOGGED_FIRST_ADV.swap(true, Ordering::Relaxed) {
            tracing::info!("prompts: sprite_advance_frame hook active");
        }
        let dev = victory_core::pad::active_device() as u8;
        let want = u32::from(dev);
        if LAST_SEEN_DEVICE.load(Ordering::Relaxed) != dev {
            LAST_SEEN_DEVICE.store(dev, Ordering::Relaxed);
            let count = LIVE_COUNT.load(Ordering::Acquire);
            if count > 0 {
                DIRTY_SPRITES.store(count, Ordering::Release);
            }
        }
        // SAFETY: `sprite` is a live `GFx::Sprite*` passed by `MovieImpl::Advance`.
        if unsafe { is_our_icon_sprite(sprite) } {
            let synced = unsafe { sync_icon_sprite(sprite, want, title) };
            if synced && DIRTY_SPRITES.load(Ordering::Acquire) > 0 {
                let addr = sprite.addr();
                let mut live = LIVE_SPRITES.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some(entry) = live.iter_mut().find(|e| e.sprite == addr) {
                    entry.last_frame = want;
                    let remaining = live.iter().filter(|e| e.last_frame != want).count();
                    DIRTY_SPRITES.store(remaining, Ordering::Release);
                }
            }
            return;
        }
        if DIRTY_SPRITES.load(Ordering::Acquire) > 0 && LIVE_COUNT.load(Ordering::Acquire) > 0 {
            // SAFETY: `sprite` is live on its owning `MovieImpl`'s thread.
            let movie_impl = unsafe { sprite_movie_impl(sprite) };
            unsafe { sweep_movie_icons(movie_impl, want, title) };
        }
    }
    // SAFETY: forwarding non-icon sprite to the title's original `GFx::Sprite::AdvanceFrame`.
    unsafe { orig_advance(sprite, next_frame, frame_pos) };
}

#[cfg(test)]
mod tests {
    use std::ffi::{CStr, c_char, c_void};
    use std::sync::Mutex;

    use super::super::fixtures::{icon_movie, known_icons};
    use super::{
        InMemory, LARGEST_MOVIE_BYTES, Location, Request, TEXT_BUFFER_BYTES, TITLE, Title,
        UiString, UiText, address_text, movie_address,
    };

    /// A UI runtime string block: twelve bytes of header, then the text and
    /// its NUL, in words so that it is aligned like the title's.
    fn block(text: &[u8]) -> Vec<u64> {
        let mut bytes = vec![0u8; 12];
        bytes.extend(text);
        bytes.push(0);
        bytes.resize(bytes.len().next_multiple_of(8), 0);
        let (words, _) = bytes.as_chunks::<8>();
        words.iter().map(|word| u64::from_le_bytes(*word)).collect()
    }

    fn string(block: &[u64]) -> UiString {
        UiString(block.as_ptr().addr())
    }

    #[test]
    fn an_address_in_memory_gives_its_address_length_and_tag() {
        assert_eq!(
            InMemory::parse("memory:$00000000DEADBEEF,300,0:tag-one"),
            Some(InMemory {
                address: 0xDEAD_BEEF,
                len: 300,
                tag: "tag-one",
            })
        );
    }

    #[test]
    fn other_addresses_are_not_in_memory() {
        for text in [
            "disk:/our/movie",
            "memory:$0000000000000000,10,0:tag",
            "memory:$00000000DEADBEEF,0,0:tag",
            "memory:$00000000DEADBEEF,7,0:tag",
            "memory:$00000000DEADBEEF,ten,0:tag",
            "memory:$00000000DEADBEEF,10,0",
            "memory:$XYZ,10,0:tag",
        ] {
            assert_eq!(InMemory::parse(text), None, "{text}");
        }
        let too_large = format!("memory:$00000000DEADBEEF,{},0:tag", LARGEST_MOVIE_BYTES + 1);
        assert_eq!(InMemory::parse(&too_large), None);
        assert!(InMemory::parse("memory:$00000000DEADBEEF,8,0:tag").is_some());
    }

    #[test]
    fn our_address_text_parses_back_to_our_movie() {
        let movie = [1u8; 9];

        let text = address_text(&movie, "our.movie").unwrap();

        assert_eq!(
            InMemory::parse(text.to_str().unwrap()),
            Some(InMemory {
                address: movie.as_ptr().addr(),
                len: 9,
                tag: "victory:our.movie",
            })
        );
    }

    #[test]
    fn a_string_gives_its_text_whatever_its_flag_bits() {
        let block = block(b"memory:$1,2,0:tag");

        // SAFETY: the block is ours and ends in a NUL.
        let read = unsafe { UiText::read(UiString(block.as_ptr().addr() | 2)) };

        assert_eq!(read.as_ref().map(UiText::as_str), Some("memory:$1,2,0:tag"));
    }

    #[test]
    fn a_null_an_empty_an_overlong_or_a_wrapping_string_gives_nothing() {
        let empty = block(b"");
        let longest = block(&[b'a'; TEXT_BUFFER_BYTES - 1]);
        let overlong = block(&[b'a'; TEXT_BUFFER_BYTES]);

        // SAFETY: a null string and one whose text would start past the end
        // of the address space are not read; the blocks are ours, end in a
        // NUL and are read no further than it.
        let read = unsafe {
            [
                UiText::read(UiString(1)).is_some(),
                UiText::read(UiString(usize::MAX)).is_some(),
                UiText::read(string(&empty)).is_some(),
                UiText::read(string(&longest)).is_some(),
                UiText::read(string(&overlong)).is_some(),
            ]
        };

        assert_eq!(read, [false, false, false, true, false]);
    }

    #[test]
    fn only_two_kinds_of_request_are_acted_on() {
        assert_eq!(Request::try_from(0), Ok(Request::HandedOver));
        assert_eq!(Request::try_from(3), Ok(Request::LoadedByAMovie));
        for kind in [1, 2, 4, u32::MAX] {
            assert_eq!(Request::try_from(kind), Err(kind));
        }
    }

    /// A stand-in for the title's function: the answer is the string its
    /// first argument names.
    unsafe extern "system" fn build_address(
        this: *mut c_void,
        out: *mut UiString,
        _: *const Location,
    ) {
        // SAFETY: the test passes a live answer slot.
        unsafe { out.write(UiString(this.addr())) };
    }

    static ASSIGNED: Mutex<Vec<String>> = Mutex::new(Vec::new());

    /// A stand-in for the title's string assignment: it records the text.
    unsafe extern "system" fn assign_string(_: *mut UiString, text: *const c_char) {
        // SAFETY: the hook passes NUL-terminated text.
        let text = unsafe { CStr::from_ptr(text) }.to_str().unwrap().to_owned();
        ASSIGNED.lock().unwrap().push(text);
    }

    /// Asks the hook as the UI runtime would: `kind` of request, the name
    /// `name` names, and the store's answer `answer` names. Returns the
    /// texts the hook assigned.
    fn ask(kind: u32, name: &[u64], answer: &[u64]) -> Vec<String> {
        let location = Location {
            kind,
            name: string(name),
        };
        let mut out = UiString(0);
        movie_address(
            answer.as_ptr().cast_mut().cast(),
            &raw mut out,
            &raw const location,
        );
        assert_eq!(out.0, answer.as_ptr().addr());
        std::mem::take(&mut *ASSIGNED.lock().unwrap())
    }

    fn in_memory(movie: &[u8], tag: &str) -> Vec<u64> {
        block(
            format!(
                "memory:${:016X},{},0:{tag}",
                movie.as_ptr().addr(),
                movie.len()
            )
            .as_bytes(),
        )
    }

    #[test]
    fn a_movie_loaded_by_name_is_answered_with_the_redrawn_copy_of_what_the_store_holds() {
        assert!(
            TITLE
                .set(Title {
                    build_address,
                    assign_string,
                    create_character: None,
                    sprite_vtable: 0,
                    sprite_dtor: None,
                    advance_frame: None,
                    execute_frame0: None,
                    goto_frame: None,
                    set_play_state: None,
                })
                .is_ok()
        );
        let name = block(b"our.movie");
        let icons = icon_movie(&known_icons());
        let again = icons.clone();
        let other = [&b"GFX\x0b"[..], &13u32.to_le_bytes(), &[0; 5]].concat();
        let (one, two) = (in_memory(&icons, "tag-one"), in_memory(&again, "tag-two"));

        // Nothing is kept yet: the title's answer stands.
        assert_eq!(ask(3, &name, &one), [""; 0]);

        assert_eq!(ask(0, &name, &one), [""; 0]);
        let served = ask(3, &name, &one);
        assert_eq!(served.len(), 1);
        let ours = InMemory::parse(&served[0]).unwrap();
        assert_eq!(ours.tag, "victory:our.movie");
        assert_ne!(ours.address, icons.as_ptr().addr());
        // Only a movie loaded by a movie is answered with the copy.
        assert_eq!(ask(2, &name, &one), [""; 0]);

        // The same movie under another tag shares the copy.
        assert_eq!(ask(0, &name, &two), [""; 0]);
        assert_eq!(ask(3, &name, &two), served);

        // The tag at another address is not the movie the copy was made of.
        let moved = in_memory(&again, "tag-one");
        assert_eq!(ask(3, &name, &moved), [""; 0]);

        // Another movie handed over under the tag ends the copy's use there.
        let replaced = in_memory(&other, "tag-one");
        assert_eq!(ask(0, &name, &replaced), [""; 0]);
        assert_eq!(ask(3, &name, &one), [""; 0]);
        assert_eq!(ask(3, &name, &two), served);
    }
}
