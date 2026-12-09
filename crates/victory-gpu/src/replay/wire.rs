//! What a capture holds and how it is written: plain little-endian bytes,
//! fields in order. Read on the machine that wrote it; nothing here is kept
//! compatible between versions beyond the number in [`VERSION`].

/// Changes with every change of the layout. 2: [`MemoryView`]s, the bytes
/// behind root views that named no buffer the capture knew (1: none). 3: the
/// source of those bytes ([`source`]), this process's memory or a read-back
/// of the card's.
pub const VERSION: u32 = 4;
/// The first bytes of `frame.bin`.
pub const MAGIC: [u8; 8] = *b"VICFRAME";
/// Debug name of our indirect argument-clamp pipeline (matched by `victory-replay`).
pub const CLAMP: &str = "victory: argument clamp";
/// Debug name of our card-memory compare pipeline (matched by `victory-replay`).
pub const COMPARE: &str = "victory: card compare";

/// Why bytes could not be read back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bad(pub &'static str);

impl std::fmt::Display for Bad {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the capture cannot be read: {}", self.0)
    }
}

impl std::error::Error for Bad {}

/// Bytes being read.
pub struct Dec<'a> {
    pub bytes: &'a [u8],
}

impl<'a> Dec<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Dec { bytes }
    }

    pub fn take(&mut self, n: usize) -> Result<&'a [u8], Bad> {
        if self.bytes.len() < n {
            return Err(Bad("it ends too early"));
        }
        let (head, tail) = self.bytes.split_at(n);
        self.bytes = tail;
        Ok(head)
    }
}

/// A value that can be written and read back.
pub trait Wire: Sized {
    fn put(&self, out: &mut Vec<u8>);
    fn get(from: &mut Dec) -> Result<Self, Bad>;
}

macro_rules! numbers {
    ($($t:ty),*) => {$(
        impl Wire for $t {
            fn put(&self, out: &mut Vec<u8>) {
                out.extend_from_slice(&self.to_le_bytes());
            }
            fn get(from: &mut Dec) -> Result<Self, Bad> {
                let bytes = from.take(size_of::<$t>())?;
                Ok(<$t>::from_le_bytes(bytes.try_into().map_err(|_| Bad("a number"))?))
            }
        }
    )*};
}
numbers!(u8, u16, u32, i32, u64, f32);

impl Wire for bool {
    fn put(&self, out: &mut Vec<u8>) {
        out.push(u8::from(*self));
    }
    fn get(from: &mut Dec) -> Result<Self, Bad> {
        Ok(u8::get(from)? != 0)
    }
}

impl<T: Wire> Wire for Vec<T> {
    fn put(&self, out: &mut Vec<u8>) {
        (self.len() as u32).put(out);
        for x in self {
            x.put(out);
        }
    }
    fn get(from: &mut Dec) -> Result<Self, Bad> {
        let n = u32::get(from)? as usize;
        // At least a byte each: a wild count is refused, not allocated.
        if n > from.bytes.len() {
            return Err(Bad("a list longer than the file"));
        }
        (0..n).map(|_| T::get(from)).collect()
    }
}

impl<T: Wire> Wire for Option<T> {
    fn put(&self, out: &mut Vec<u8>) {
        self.is_some().put(out);
        if let Some(x) = self {
            x.put(out);
        }
    }
    fn get(from: &mut Dec) -> Result<Self, Bad> {
        Ok(if bool::get(from)? {
            Some(T::get(from)?)
        } else {
            None
        })
    }
}

impl<T: Wire + Copy + Default, const N: usize> Wire for [T; N] {
    fn put(&self, out: &mut Vec<u8>) {
        for x in self {
            x.put(out);
        }
    }
    fn get(from: &mut Dec) -> Result<Self, Bad> {
        let mut all = [T::default(); N];
        for x in &mut all {
            *x = T::get(from)?;
        }
        Ok(all)
    }
}

impl Wire for String {
    fn put(&self, out: &mut Vec<u8>) {
        (self.len() as u32).put(out);
        out.extend_from_slice(self.as_bytes());
    }
    fn get(from: &mut Dec) -> Result<Self, Bad> {
        let n = u32::get(from)? as usize;
        String::from_utf8(from.take(n)?.to_vec()).map_err(|_| Bad("a name that is not text"))
    }
}

/// Bytes copied whole.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Blob(pub Vec<u8>);

impl Wire for Blob {
    fn put(&self, out: &mut Vec<u8>) {
        (self.0.len() as u64).put(out);
        out.extend_from_slice(&self.0);
    }
    fn get(from: &mut Dec) -> Result<Self, Bad> {
        let n = u64::get(from)? as usize;
        Ok(Blob(from.take(n)?.to_vec()))
    }
}

macro_rules! tuples {
    ($($t:ident $i:tt),*) => {
        impl<$($t: Wire),*> Wire for ($($t,)*) {
            fn put(&self, out: &mut Vec<u8>) {
                $(self.$i.put(out);)*
            }
            fn get(from: &mut Dec) -> Result<Self, Bad> {
                Ok(($($t::get(from)?,)*))
            }
        }
    };
}
tuples!(A 0, B 1);
tuples!(A 0, B 1, C 2);

macro_rules! wire_struct {
    ($(#[$meta:meta])* $name:ident { $($(#[$fmeta:meta])* $f:ident : $t:ty),* $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Debug, PartialEq)]
        pub struct $name { $($(#[$fmeta])* pub $f: $t),* }
        impl Wire for $name {
            fn put(&self, out: &mut Vec<u8>) {
                $(self.$f.put(out);)*
            }
            fn get(from: &mut Dec) -> Result<Self, Bad> {
                Ok($name { $($f: <$t>::get(from)?),* })
            }
        }
    };
}

macro_rules! wire_enum {
    ($(#[$meta:meta])* $name:ident { $($(#[$vmeta:meta])* $tag:literal $var:ident { $($f:ident : $t:ty),* $(,)? }),* $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Debug, PartialEq)]
        pub enum $name { $($(#[$vmeta])* $var { $($f: $t),* }),* }
        impl Wire for $name {
            fn put(&self, out: &mut Vec<u8>) {
                match self {
                    $($name::$var { $($f),* } => {
                        out.push($tag);
                        $($f.put(out);)*
                    })*
                }
            }
            fn get(from: &mut Dec) -> Result<Self, Bad> {
                Ok(match u8::get(from)? {
                    $($tag => $name::$var { $($f: <$t>::get(from)?),* },)*
                    _ => return Err(Bad("a kind that does not exist")),
                })
            }
        }
    };
}

/// No object.
pub const NONE: u32 = 0;
/// All subresources.
pub const ALL: u32 = u32::MAX;

/// What a descriptor slot holds: the view last made in it. `res` and
/// `counter` are object ids; `desc` the view's description as D3D12 lays it
/// out (a sampler's is the longest: 52 bytes). In a capture file a constant
/// buffer view's buffer is in `res` and, in place of the address, the
/// offset in it.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Slot {
    pub kind: u8,
    /// Whether a description was given.
    pub described: u8,
    pub pad: u16,
    pub res: u32,
    pub counter: u32,
    pub desc: [u8; 52],
}

/// Kinds of [`Slot`].
pub mod slot {
    pub const EMPTY: u8 = 0;
    pub const CBV: u8 = 1;
    pub const SRV: u8 = 2;
    pub const UAV: u8 = 3;
    pub const SAMPLER: u8 = 4;
    pub const RTV: u8 = 5;
    pub const DSV: u8 = 6;
}

impl Slot {
    pub const EMPTY: Slot = Slot {
        kind: slot::EMPTY,
        described: 0,
        pad: 0,
        res: NONE,
        counter: NONE,
        desc: [0; 52],
    };

    /// A slot of `kind` with the description at `desc` (`size` bytes), if any.
    ///
    /// # Safety
    /// `desc` is null or points at a description of `size` bytes.
    pub unsafe fn new(kind: u8, res: u32, counter: u32, desc: *const u8, size: usize) -> Slot {
        let mut s = Slot {
            kind,
            res,
            counter,
            ..Slot::EMPTY
        };
        if !desc.is_null() {
            s.described = 1;
            // SAFETY: the caller's description, at most 52 bytes of it.
            unsafe { std::ptr::copy_nonoverlapping(desc, s.desc.as_mut_ptr(), size.min(52)) };
        }
        s
    }

    /// A constant buffer view's address (or its offset, in a file).
    pub fn address(&self) -> u64 {
        u64::from_le_bytes([
            self.desc[0],
            self.desc[1],
            self.desc[2],
            self.desc[3],
            self.desc[4],
            self.desc[5],
            self.desc[6],
            self.desc[7],
        ])
    }

    pub fn set_address(&mut self, address: u64) {
        self.desc[..8].copy_from_slice(&address.to_le_bytes());
    }
}

impl Wire for Slot {
    fn put(&self, out: &mut Vec<u8>) {
        out.push(self.kind);
        out.push(self.described);
        self.res.put(out);
        self.counter.put(out);
        // Most descriptions are 40 bytes or less.
        let n = self.desc.iter().rposition(|&b| b != 0).map_or(0, |i| i + 1);
        out.push(n as u8);
        out.extend_from_slice(&self.desc[..n]);
    }
    fn get(from: &mut Dec) -> Result<Self, Bad> {
        let (kind, described) = (u8::get(from)?, u8::get(from)?);
        let (res, counter) = (u32::get(from)?, u32::get(from)?);
        let n = u8::get(from)? as usize;
        if n > 52 {
            return Err(Bad("a view's description"));
        }
        let mut desc = [0; 52];
        desc[..n].copy_from_slice(from.take(n)?);
        Ok(Slot {
            kind,
            described,
            pad: 0,
            res,
            counter,
            desc,
        })
    }
}

wire_enum! {
    /// A GPU address.
    Va {
        0 Null {},
        1 At { res: u32, offset: u64 },
        /// In no buffer the recorder knows.
        2 Unknown { address: u64 },
    }
}

wire_enum! {
    /// One side of a texture copy.
    Loc {
        0 Sub { res: u32, sub: u32 },
        1 Placed { res: u32, offset: u64, format: i32, size: [u32; 3], pitch: u32 },
    }
}

wire_enum! {
    /// One barrier of a `ResourceBarrier` call.
    Barrier {
        0 Transition { flags: i32, res: u32, sub: u32, before: i32, after: i32 },
        1 Alias { flags: i32, before: u32, after: u32 },
        2 Uav { flags: i32, res: u32 },
    }
}

wire_enum! {
    /// A command of a list, objects by id, views by what they hold.
    Cmd {
        1 Draw { vertices: u32, instances: u32, first: u32, first_instance: u32 },
        2 DrawIndexed { indices: u32, instances: u32, first: u32, base: i32, first_instance: u32 },
        3 Dispatch { groups: [u32; 3] },
        4 DispatchMesh { groups: [u32; 3] },
        5 CopyBuffer { dst: u32, dst_at: u64, src: u32, src_at: u64, len: u64 },
        6 CopyTexture { dst: Loc, at: [u32; 3], src: Loc, part: Option<[u32; 6]> },
        7 CopyResource { dst: u32, src: u32 },
        8 Resolve { dst: u32, dst_sub: u32, src: u32, src_sub: u32, format: i32 },
        9 ResolveRegion { dst: u32, dst_sub: u32, at: [u32; 2], src: u32, src_sub: u32, part: Option<[i32; 4]>, format: i32, mode: i32 },
        10 Topology { kind: i32 },
        11 Viewports { all: Vec<[f32; 6]> },
        12 Scissors { all: Vec<[i32; 4]> },
        13 BlendFactor { factor: Option<[f32; 4]> },
        14 StencilRef { value: u32 },
        15 Pipeline { pso: u32 },
        16 Barriers { all: Vec<Barrier> },
        17 Heaps { heaps: Vec<u32> },
        18 RootSignature { graphics: bool, root: u32 },
        19 Table { graphics: bool, param: u32, heap: u32, slot: u32 },
        20 Constants { graphics: bool, param: u32, offset: u32, values: Vec<u32> },
        21 RootView { graphics: bool, kind: u8, param: u32, va: Va },
        22 IndexBuffer { view: Option<(Va, u32, i32)> },
        23 VertexBuffers { start: u32, count: u32, views: Option<Vec<(Va, u32, u32)>> },
        24 Targets { colors: Vec<Slot>, depth: Option<Slot> },
        25 ClearDepth { view: Slot, flags: i32, depth: f32, stencil: u8, rects: Vec<[i32; 4]> },
        26 ClearTarget { view: Slot, color: [f32; 4], rects: Vec<[i32; 4]> },
        27 Discard { res: u32, rects: Vec<[i32; 4]>, subs: Option<[u32; 2]> },
        28 BeginQuery { heap: u32, kind: i32, index: u32 },
        29 EndQuery { heap: u32, kind: i32, index: u32 },
        30 ResolveQuery { heap: u32, kind: i32, first: u32, count: u32, dst: u32, at: u64 },
        31 Indirect { signature: u32, most: u32, args: u32, at: u64, count: u32, count_at: u64 },
        32 WriteImmediate { all: Vec<(Va, u32, i32)> },
        33 DepthBounds { min: f32, max: f32 },
        /// An enhanced `Barrier` call (`ID3D12GraphicsCommandList7`): its
        /// global barriers (sync before and after, access before and
        /// after), and those of buffers and textures.
        34 Enhanced { globals: Vec<[u32; 4]>, buffers: Vec<BufferBarrier>, textures: Vec<TextureBarrier> },
    }
}

wire_struct! {
    /// An enhanced barrier of a buffer: sync and access before and after.
    BufferBarrier { sync: [u32; 2], access: [u32; 2], res: u32, offset: u64, size: u64 }
}

wire_struct! {
    /// An enhanced barrier of a texture: sync, access and layout before and
    /// after; `subs` is `D3D12_BARRIER_SUBRESOURCE_RANGE` (a first index of
    /// `0xffffffff` with no levels: all).
    TextureBarrier { sync: [u32; 2], access: [u32; 2], layout: [u32; 2], res: u32, subs: [u32; 6], flags: u32 }
}

/// The highest kind number of [`Cmd`].
#[cfg(test)]
const LAST_CMD: u8 = 34;

impl Cmd {
    /// The commands of a list's bytes.
    pub fn all(bytes: &[u8]) -> Result<Vec<Cmd>, Bad> {
        let mut from = Dec::new(bytes);
        let mut all = Vec::new();
        while !from.bytes.is_empty() {
            all.push(Cmd::get(&mut from)?);
        }
        Ok(all)
    }

    /// Whether it makes the card work (and is timed on its own).
    pub fn works(&self) -> bool {
        self.runs_shaders()
            || matches!(
                self,
                Cmd::CopyBuffer { .. }
                    | Cmd::CopyTexture { .. }
                    | Cmd::CopyResource { .. }
                    | Cmd::Resolve { .. }
                    | Cmd::ResolveRegion { .. }
                    | Cmd::ClearDepth { .. }
                    | Cmd::ClearTarget { .. }
                    | Cmd::Discard { .. }
                    | Cmd::ResolveQuery { .. }
                    | Cmd::WriteImmediate { .. }
            )
    }

    /// Whether it is a barrier call, of either kind.
    pub fn is_barrier(&self) -> bool {
        matches!(self, Cmd::Barriers { .. } | Cmd::Enhanced { .. })
    }

    /// Whether it runs the pipeline bound.
    pub fn runs_shaders(&self) -> bool {
        matches!(
            self,
            Cmd::Draw { .. }
                | Cmd::DrawIndexed { .. }
                | Cmd::Dispatch { .. }
                | Cmd::DispatchMesh { .. }
                | Cmd::Indirect { .. }
        )
    }
}

wire_struct! {
    HeapProps { kind: i32, cpu: i32, pool: i32 }
}

wire_struct! {
    /// A resource description (`D3D12_RESOURCE_DESC`).
    Desc {
        dimension: i32,
        alignment: u64,
        width: u64,
        height: u32,
        depth: u16,
        mips: u16,
        format: i32,
        samples: [u32; 2],
        layout: i32,
        flags: i32,
    }
}

wire_struct! {
    Heap { id: u32, size: u64, props: HeapProps, alignment: u64, flags: i32 }
}

wire_enum! {
    /// How a resource got its memory.
    Place {
        0 Committed { props: HeapProps, flags: i32 },
        1 Placed { heap: u32, offset: u64 },
        /// A swap chain's buffer.
        2 BackBuffer {},
        /// A reserved resource (`CreateReservedResource`): no memory of its
        /// own, only tiles of heaps mapped into it. The regions mapped by
        /// the time the frame was written, in the order `UpdateTileMappings`
        /// took them, each `[subresource, x, y, z, tiles, use_box, width,
        /// height, depth, unmapped]`; the replay maps them to heaps of its
        /// own, so the card reads the same tiles through the same layout.
        3 Reserved { regions: Vec<[u32; 10]> },
    }
}

wire_struct! {
    Resource {
        id: u32,
        place: Place,
        desc: Desc,
        /// The state it was made in.
        made_in: i32,
        clear: Option<[u32; 5]>,
        /// Its states at the start of the frame: one, or one for each
        /// subresource. Buffers start in the common state.
        state: Vec<u32>,
        /// Not the one in use where placed resources overlap: its contents
        /// are not in the capture.
        idle: bool,
        /// Made after the frame started.
        late: bool,
        name: String,
    }
}

wire_enum! {
    /// A part of a pipeline description.
    Part {
        0 Root { root: u32 },
        /// Shader code: the number of its blob ([`Frame::codes`]).
        1 Code { kind: i32, blob: u32 },
        /// Plain data.
        2 Plain { kind: i32, data: Blob },
        3 Layout { elements: Vec<(String, [u32; 6])> },
    }
}

wire_struct! {
    Pipeline { id: u32, parts: Vec<Part>, name: String }
}

wire_struct! {
    /// Bytes in `shaders.bin`.
    Code { at: u64, len: u64, hash: [u8; 32] }
}

wire_struct! {
    Signature { id: u32, stride: u32, args: Vec<[u32; 4]>, root: u32 }
}

wire_struct! {
    DescriptorHeap { id: u32, kind: i32, count: u32, flags: i32, runs: Vec<(u32, u32, Slot)> }
}

wire_struct! {
    QueryHeap { id: u32, kind: i32, count: u32 }
}

wire_struct! {
    List { kind: i32, commands: Blob }
}

wire_struct! {
    /// Bytes the CPU (or an earlier submission) put into a buffer the CPU
    /// sees, by the time a submission went to the card (in `deltas.bin`).
    Delta { res: u32, at: u64, len: u64, file: u64 }
}

wire_struct! {
    Submit {
        frame: u32,
        /// Lists by number; [`MISSING`] for one that was not recorded.
        lists: Vec<u32>,
        deltas: Vec<Delta>,
        /// Descriptor slots written since the submission before.
        views: Vec<(u32, u32, Slot)>,
    }
}

/// In [`Submit::lists`].
pub const MISSING: u32 = u32::MAX;

wire_struct! {
    /// A command queue a frame's work was sent to. `kind` is
    /// `D3D12_COMMAND_LIST_TYPE` (0 drawing, 1 compute, 2 copy).
    Queue { id: u32, kind: i32, node: u32 }
}

wire_enum! {
    /// One submission of the frame, in the order they were sent.
    Event {
        /// A submission of the drawing queue: [`Frame::submits`]`[submit]`.
        0 Draw { submit: u32 },
        /// `lists` on queue `queue` (`frame` says what they belong to): the
        /// work sent to a queue other than the drawing one, which a capture
        /// of [`VERSION`] 3 and before does not hold.
        1 Other { queue: u32, frame: u32, lists: Vec<u32> },
    }
}

wire_struct! {
    /// A fence signal or a queue's wait on one: `at` is the number of events
    /// before it (0: before the frame's first event; `events.len()`: after the
    /// last). A replay serializes the queues and needs these to say when a
    /// wait is for work the capture does not have.
    Edge { at: u32, wait: u8, queue: u32, fence: u32, value: u64 }
}

impl Edge {
    /// Whether it is a queue's wait (else a signal).
    pub fn is_wait(&self) -> bool {
        self.wait != 0
    }
}

/// How many of `edges` wait on a fence value no signal before them reaches: a
/// capture that holds not all the work the frame waits for (a queue starts the
/// work before the capture does, or its lists were not recorded).
pub fn waits_without_signal(edges: &[Edge]) -> u32 {
    let mut most: std::collections::HashMap<u32, u64> = std::collections::HashMap::new();
    let mut missing = 0;
    for e in edges {
        if e.is_wait() {
            if most.get(&e.fence).copied().unwrap_or(0) < e.value {
                missing += 1;
            }
        } else {
            let seen = most.entry(e.fence).or_default();
            *seen = (*seen).max(e.value);
        }
    }
    missing
}

wire_struct! {
    /// Contents at the start of the frame, in `contents.bin`: of a buffer,
    /// `len` bytes from `first`; of a texture, `count` subresources from
    /// `first`, laid out as `GetCopyableFootprints` lays them out.
    Content {
        res: u32,
        first: u64,
        count: u32,
        len: u64,
        /// Where in the file; [`ZERO`] if all bytes are zero.
        file: u64,
    }
}

/// In [`Content::file`].
pub const ZERO: u64 = u64::MAX;

wire_struct! {
    /// A frame's picture: a texture as it was when presented (in
    /// `present.bin`).
    Present { submits: u32, res: u32, width: u32, height: u32, format: i32, pitch: u32, file: u64 }
}

wire_struct! {
    /// Bytes behind a root view whose address named no buffer the capture knew
    /// ([`Va::Unknown`]), read when the frame was written: the card reads the
    /// same bytes where the recording host did instead of a buffer of zeros
    /// (the saved capture's `victory: argument clamp` pass read its arguments
    /// from such an address).
    ///
    /// A replay binds the root view at `va` to a buffer that stands for the
    /// memory there, `[va, va + span)`; this holds the bytes at `at` of it
    /// (`span` is the most `at + len` of all the views of one `va`). A root
    /// view's memory is often card memory the CPU cannot read, and a clamp
    /// reads its records at offsets of tens of megabytes into it, so only the
    /// windows it reads are taken: `at` may be far in, and `va + at` is where
    /// the bytes were read.
    ///
    /// `readable`: how many of the `bytes` were read (fault-safe, or by the
    /// card: only what could be read; the rest are zeros). `source`: who read
    /// them ([`source`]).
    MemoryView { va: u64, readable: u64, source: u8, at: u64, bytes: Blob }
}

/// Who read a [`MemoryView`]'s or a [`RootMemory`]'s bytes.
pub mod source {
    /// This process's memory: the capture read them with the CPU.
    pub const PC: u8 = 0;
    /// The card's memory, which the CPU cannot read: the capture had the card
    /// copy them into a read-back buffer.
    pub const CARD: u8 = 1;
    /// Nothing was read: the memory is not in the capture, and a replay reads
    /// zeros there rather than a buffer whose contents it cannot know.
    pub const ZEROS: u8 = 2;
}

/// `views.bin`: the memory behind root views a replay must not read from the
/// buffer the capture recorded for them, keyed by that buffer and the offset a
/// replay binds at the root view — a replay's own buffers lie at other
/// addresses, so an address does not identify the memory there, but the
/// `(resource, offset)` pair does. [`Frame::memory_views`] stays for root views
/// keyed by their bare address (memory no buffer was known for).
pub const VIEWS_MAGIC: [u8; 8] = *b"VICVIEWS";
/// Changes with the layout of `views.bin`.
pub const VIEWS_VERSION: u32 = 1;

wire_struct! {
    /// The bytes a capture took from the memory of a root view that named a
    /// recorded buffer: `res` and `offset` are the buffer and the offset the
    /// replay binds there (the root view's address there); the bytes are at
    /// `at` from that address, in a buffer that reaches `at + len` (the
    /// furthest window of the same root view). `readable == 0` with no bytes:
    /// nothing was read; the replay binds a buffer of zeros, never the recorded
    /// buffer (`source` is [`source::ZEROS`]).
    RootMemory { res: u32, offset: u64, readable: u64, source: u8, at: u64, bytes: Blob }
}

wire_struct! {
    /// `views.bin`.
    Views { roots: Vec<RootMemory> }
}

impl Views {
    pub fn write(&self, path: &std::path::Path) -> std::io::Result<()> {
        let mut out = VIEWS_MAGIC.to_vec();
        VIEWS_VERSION.put(&mut out);
        self.put(&mut out);
        std::fs::write(path, out)
    }

    pub fn read(path: &std::path::Path) -> anyhow::Result<Views> {
        let bytes = std::fs::read(path)?;
        let mut from = Dec::new(&bytes);
        if from.take(8)? != VIEWS_MAGIC {
            return Err(Bad("it is not a views file").into());
        }
        let version = u32::get(&mut from)?;
        if version == 0 || version > VIEWS_VERSION {
            return Err(Bad("it was made by another version of the recorder").into());
        }
        let views = Views::get(&mut from)?;
        if !from.bytes.is_empty() {
            return Err(Bad("bytes after its end").into());
        }
        Ok(views)
    }
}

/// The [`MemoryView`]s of a [`Frame`], which a capture of [`VERSION`] 1 does
/// not have: [`Frame::read`] gives such a capture an empty list.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MemoryViews(pub Vec<MemoryView>);

impl Wire for MemoryViews {
    fn put(&self, out: &mut Vec<u8>) {
        self.0.put(out);
    }
    fn get(from: &mut Dec) -> Result<Self, Bad> {
        Ok(MemoryViews(Vec::<MemoryView>::get(from)?))
    }
}

wire_struct! {
    /// A [`MemoryView`] as a capture of [`VERSION`] 2 wrote it, before the
    /// source was noted: its bytes are from this process's memory.
    MemoryViewV2 { va: u64, readable: u64, bytes: Blob }
}

wire_struct! {
    /// A [`Frame`] as a capture of [`VERSION`] 2 wrote it: every field the
    /// same but the memory views ([`MemoryViewV2`]).
    FrameV2 {
        adapter: String,
        vendor: u32,
        device: u32,
        notes: Vec<String>,
        heaps: Vec<Heap>,
        resources: Vec<Resource>,
        roots: Vec<(u32, Blob)>,
        codes: Vec<Code>,
        pipelines: Vec<Pipeline>,
        signatures: Vec<Signature>,
        descriptor_heaps: Vec<DescriptorHeap>,
        query_heaps: Vec<QueryHeap>,
        lists: Vec<List>,
        submits: Vec<Submit>,
        contents: Vec<Content>,
        presents: Vec<Present>,
        memory_views: Vec<MemoryViewV2>,
    }
}

wire_struct! {
    /// A [`Frame`] as a capture of [`VERSION`] 3 wrote it: every field the
    /// same but the queues, events and edges a frame of queued work has.
    FrameV3 {
        adapter: String,
        vendor: u32,
        device: u32,
        notes: Vec<String>,
        heaps: Vec<Heap>,
        resources: Vec<Resource>,
        roots: Vec<(u32, Blob)>,
        codes: Vec<Code>,
        pipelines: Vec<Pipeline>,
        signatures: Vec<Signature>,
        descriptor_heaps: Vec<DescriptorHeap>,
        query_heaps: Vec<QueryHeap>,
        lists: Vec<List>,
        submits: Vec<Submit>,
        contents: Vec<Content>,
        presents: Vec<Present>,
        memory_views: MemoryViews,
    }
}

/// A frame whose work all went to one drawing queue: what a capture before
/// [`VERSION`] 4 holds. Its events are a drawing submission each.
fn one_direct_queue(submits: usize) -> (Vec<Queue>, Vec<Event>, Vec<Edge>) {
    (
        vec![Queue {
            id: 0,
            kind: 0,
            node: 0,
        }],
        (0..submits as u32).map(|submit| Event::Draw { submit }).collect(),
        Vec::new(),
    )
}

impl From<FrameV3> for Frame {
    fn from(f: FrameV3) -> Frame {
        let (queues, events, edges) = one_direct_queue(f.submits.len());
        Frame {
            adapter: f.adapter,
            vendor: f.vendor,
            device: f.device,
            notes: f.notes,
            heaps: f.heaps,
            resources: f.resources,
            roots: f.roots,
            codes: f.codes,
            pipelines: f.pipelines,
            signatures: f.signatures,
            descriptor_heaps: f.descriptor_heaps,
            query_heaps: f.query_heaps,
            lists: f.lists,
            submits: f.submits,
            contents: f.contents,
            presents: f.presents,
            memory_views: f.memory_views,
            queues,
            events,
            edges,
        }
    }
}

impl From<FrameV2> for Frame {
    fn from(f: FrameV2) -> Frame {
        let (queues, events, edges) = one_direct_queue(f.submits.len());
        Frame {
            adapter: f.adapter,
            vendor: f.vendor,
            device: f.device,
            notes: f.notes,
            heaps: f.heaps,
            resources: f.resources,
            roots: f.roots,
            codes: f.codes,
            pipelines: f.pipelines,
            signatures: f.signatures,
            descriptor_heaps: f.descriptor_heaps,
            query_heaps: f.query_heaps,
            lists: f.lists,
            submits: f.submits,
            contents: f.contents,
            presents: f.presents,
            memory_views: MemoryViews(
                f.memory_views
                    .into_iter()
                    .map(|v| MemoryView {
                        va: v.va,
                        readable: v.readable,
                        source: source::PC,
                        at: 0,
                        bytes: v.bytes,
                    })
                    .collect(),
            ),
            queues,
            events,
            edges,
        }
    }
}

wire_struct! {
    Frame {
        adapter: String,
        vendor: u32,
        device: u32,
        /// What the recorder could not record, and how it went.
        notes: Vec<String>,
        heaps: Vec<Heap>,
        resources: Vec<Resource>,
        roots: Vec<(u32, Blob)>,
        codes: Vec<Code>,
        pipelines: Vec<Pipeline>,
        signatures: Vec<Signature>,
        descriptor_heaps: Vec<DescriptorHeap>,
        query_heaps: Vec<QueryHeap>,
        lists: Vec<List>,
        submits: Vec<Submit>,
        contents: Vec<Content>,
        presents: Vec<Present>,
        /// The bytes behind root views of memory no buffer was known for
        /// ([`MemoryView`]); a capture of [`VERSION`] 1 has none.
        memory_views: MemoryViews,
        /// The queues the work was sent to ([`Queue`]); a capture before
        /// [`VERSION`] 4 has the one drawing queue, id 0.
        queues: Vec<Queue>,
        /// The submissions in the order they were sent ([`Event`]).
        events: Vec<Event>,
        /// Fence signals and waits ([`Edge`]), in the order they happened.
        edges: Vec<Edge>,
    }
}

impl Frame {
    pub fn write(&self, path: &std::path::Path) -> std::io::Result<()> {
        let mut out = MAGIC.to_vec();
        VERSION.put(&mut out);
        self.put(&mut out);
        std::fs::write(path, out)
    }

    pub fn read(path: &std::path::Path) -> anyhow::Result<Frame> {
        let bytes = std::fs::read(path)?;
        let mut from = Dec::new(&bytes);
        if from.take(8)? != MAGIC {
            return Err(Bad("it is not a frame").into());
        }
        let version = u32::get(&mut from)?;
        if version == 0 || version > VERSION {
            return Err(Bad("it was made by another version of the recorder").into());
        }
        let frame = if version == VERSION {
            Frame::get(&mut from)?
        } else if version == 3 {
            // A version 3 capture holds every field the same but the queues,
            // events and edges: its work is all drawing-queue submissions.
            let frame = FrameV3::get(&mut from)?;
            if !from.bytes.is_empty() {
                return Err(Bad("bytes after its end").into());
            }
            return Ok(Frame::from(frame));
        } else {
            // An older capture holds every field the same in [`FrameV2`] (a
            // capture of version 1 has no memory views at all: read it as one
            // with none, its bytes copied for the count that is added).
            let rest = if version == 1 {
                let mut rest = from.bytes.to_vec();
                0u32.put(&mut rest);
                rest
            } else {
                from.bytes.to_vec()
            };
            let mut older = Dec::new(&rest);
            let frame = Frame::from(FrameV2::get(&mut older)?);
            if !older.bytes.is_empty() {
                return Err(Bad("bytes after its end").into());
            }
            return Ok(frame);
        };
        if !from.bytes.is_empty() {
            return Err(Bad("bytes after its end").into());
        }
        Ok(frame)
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    fn there_and_back<T: Wire + PartialEq + std::fmt::Debug>(x: &T) {
        let mut out = Vec::new();
        x.put(&mut out);
        let mut from = Dec::new(&out);
        assert_eq!(&T::get(&mut from).unwrap(), x);
        assert!(from.bytes.is_empty(), "bytes left over");
        // Cut anywhere, it is refused and does not panic.
        for n in 0..out.len() {
            assert!(T::get(&mut Dec::new(&out[..n])).is_err());
        }
    }

    fn view() -> Slot {
        let mut desc = [0; 52];
        desc[3] = 7;
        desc[51] = 9;
        Slot {
            kind: slot::SAMPLER,
            described: 1,
            pad: 0,
            res: 4,
            counter: 5,
            desc,
        }
    }

    fn at() -> Va {
        Va::At {
            res: 3,
            offset: 1 << 40,
        }
    }

    pub fn every_command() -> Vec<Cmd> {
        let placed = Loc::Placed {
            res: 5,
            offset: 512,
            format: 28,
            size: [4, 5, 6],
            pitch: 256,
        };
        let rects = vec![[1, 2, 3, 4]];
        vec![
            Cmd::Draw {
                vertices: 1,
                instances: 2,
                first: 3,
                first_instance: 4,
            },
            Cmd::DrawIndexed {
                indices: 1,
                instances: 2,
                first: 3,
                base: -4,
                first_instance: 5,
            },
            Cmd::Dispatch { groups: [1, 2, 3] },
            Cmd::DispatchMesh { groups: [4, 5, 6] },
            Cmd::CopyBuffer {
                dst: 1,
                dst_at: 2,
                src: 3,
                src_at: 4,
                len: 5,
            },
            Cmd::CopyTexture {
                dst: Loc::Sub { res: 1, sub: 2 },
                at: [3, 4, 5],
                src: placed,
                part: Some([1, 2, 3, 4, 5, 6]),
            },
            Cmd::CopyResource { dst: 1, src: 2 },
            Cmd::Resolve {
                dst: 1,
                dst_sub: 2,
                src: 3,
                src_sub: 4,
                format: 28,
            },
            Cmd::ResolveRegion {
                dst: 1,
                dst_sub: 2,
                at: [3, 4],
                src: 5,
                src_sub: 6,
                part: Some([0, 1, 2, 3]),
                format: 28,
                mode: 1,
            },
            Cmd::Topology { kind: 4 },
            Cmd::Viewports {
                all: vec![[0.0, 1.0, 2.0, 3.0, 0.5, 1.0]; 2],
            },
            Cmd::Scissors { all: rects.clone() },
            Cmd::BlendFactor {
                factor: Some([0.1, 0.2, 0.3, 0.4]),
            },
            Cmd::BlendFactor { factor: None },
            Cmd::StencilRef { value: 255 },
            Cmd::Pipeline { pso: 9 },
            Cmd::Barriers {
                all: vec![
                    Barrier::Transition {
                        flags: 1,
                        res: 2,
                        sub: ALL,
                        before: 4,
                        after: 8,
                    },
                    Barrier::Alias {
                        flags: 0,
                        before: 1,
                        after: 2,
                    },
                    Barrier::Uav { flags: 0, res: 0 },
                ],
            },
            Cmd::Heaps { heaps: vec![1, 2] },
            Cmd::RootSignature {
                graphics: true,
                root: 3,
            },
            Cmd::Table {
                graphics: false,
                param: 1,
                heap: 2,
                slot: 1 << 20,
            },
            Cmd::Constants {
                graphics: true,
                param: 1,
                offset: 2,
                values: vec![3, 4, 5],
            },
            Cmd::RootView {
                graphics: true,
                kind: slot::CBV,
                param: 1,
                va: at(),
            },
            Cmd::IndexBuffer {
                view: Some((at(), 5, 42)),
            },
            Cmd::IndexBuffer { view: None },
            Cmd::VertexBuffers {
                start: 1,
                count: 1,
                views: Some(vec![(Va::Unknown { address: 5 }, 6, 7)]),
            },
            Cmd::VertexBuffers {
                start: 1,
                count: 3,
                views: None,
            },
            Cmd::Targets {
                colors: vec![view(); 3],
                depth: Some(view()),
            },
            Cmd::ClearDepth {
                view: view(),
                flags: 3,
                depth: 0.5,
                stencil: 7,
                rects: rects.clone(),
            },
            Cmd::ClearTarget {
                view: view(),
                color: [1.0, 2.0, 3.0, 4.0],
                rects: Vec::new(),
            },
            Cmd::Discard {
                res: 1,
                rects,
                subs: Some([0, 2]),
            },
            Cmd::BeginQuery {
                heap: 1,
                kind: 0,
                index: 2,
            },
            Cmd::EndQuery {
                heap: 1,
                kind: 2,
                index: 3,
            },
            Cmd::ResolveQuery {
                heap: 1,
                kind: 2,
                first: 3,
                count: 4,
                dst: 5,
                at: 6,
            },
            Cmd::Indirect {
                signature: 1,
                most: 2,
                args: 3,
                at: 4,
                count: 5,
                count_at: 6,
            },
            Cmd::WriteImmediate {
                all: vec![(at(), 1, 2), (Va::Null {}, 3, 4)],
            },
            Cmd::DepthBounds {
                min: 0.25,
                max: 0.75,
            },
            Cmd::Enhanced {
                globals: vec![[0x1, 0x2, 0x8, 0x80]],
                buffers: vec![BufferBarrier {
                    sync: [1, 2],
                    access: [4, 8],
                    res: 3,
                    offset: 0,
                    size: u64::MAX,
                }],
                textures: vec![TextureBarrier {
                    sync: [1, 2],
                    access: [4, 8],
                    layout: [3, 1],
                    res: 7,
                    subs: [0xffff_ffff, 0, 0, 0, 0, 0],
                    flags: 1,
                }],
            },
        ]
    }

    #[test]
    fn every_command_comes_back() {
        let all = every_command();
        let mut bytes = Vec::new();
        for c in &all {
            there_and_back(c);
            c.put(&mut bytes);
        }
        assert_eq!(Cmd::all(&bytes).unwrap(), all);
        assert!(Cmd::all(&[250]).is_err());
        // Every kind there is stands in the list above.
        let kinds: std::collections::BTreeSet<u8> = all
            .iter()
            .map(|c| {
                let mut out = Vec::new();
                c.put(&mut out);
                out[0]
            })
            .collect();
        assert_eq!(
            kinds.into_iter().collect::<Vec<_>>(),
            (1..=LAST_CMD).collect::<Vec<u8>>()
        );
        assert!(
            Cmd::all(&[LAST_CMD + 1]).is_err(),
            "a kind was added: bring LAST_CMD and the list above up to date"
        );
    }

    #[test]
    fn a_frame_comes_back() {
        let props = HeapProps {
            kind: 4,
            cpu: 3,
            pool: 1,
        };
        let desc = Desc {
            dimension: 3,
            alignment: 65536,
            width: 1 << 33,
            height: 5,
            depth: 6,
            mips: 7,
            format: 28,
            samples: [1, 0],
            layout: 1,
            flags: 4,
        };
        let resource = Resource {
            id: 2,
            place: Place::Placed {
                heap: 1,
                offset: 65536,
            },
            desc,
            made_in: 4,
            clear: Some([28, 1, 2, 3, 4]),
            state: vec![1, 2, 3],
            idle: false,
            late: true,
            name: "a texture".into(),
        };
        let frame = Frame {
            adapter: "a card".into(),
            vendor: 0x1002,
            device: 0x744c,
            notes: vec!["nothing".into()],
            heaps: vec![Heap {
                id: 1,
                size: 64 << 20,
                props: props.clone(),
                alignment: 65536,
                flags: 0x84,
            }],
            resources: vec![
                resource.clone(),
                Resource {
                    place: Place::Committed { props, flags: 8 },
                    ..resource.clone()
                },
                Resource {
                    place: Place::BackBuffer {},
                    clear: None,
                    ..resource
                },
            ],
            roots: vec![(3, Blob(vec![1, 2, 3]))],
            codes: vec![Code {
                at: 1,
                len: 2,
                hash: [7; 32],
            }],
            pipelines: vec![Pipeline {
                id: 4,
                parts: vec![
                    Part::Root { root: 3 },
                    Part::Code { kind: 25, blob: 0 },
                    Part::Plain {
                        kind: 8,
                        data: Blob(vec![9; 20]),
                    },
                    Part::Layout {
                        elements: vec![("POSITION".into(), [1, 2, 3, 4, 5, 6])],
                    },
                ],
                name: "a pipeline".into(),
            }],
            signatures: vec![Signature {
                id: 5,
                stride: 12,
                args: vec![[10, 0, 0, 0]],
                root: 0,
            }],
            descriptor_heaps: vec![DescriptorHeap {
                id: 6,
                kind: 0,
                count: 10,
                flags: 1,
                runs: vec![(0, 9, Slot::EMPTY), (9, 1, view())],
            }],
            query_heaps: vec![QueryHeap {
                id: 7,
                kind: 1,
                count: 8,
            }],
            lists: vec![List {
                kind: 0,
                commands: Blob(vec![1, 2]),
            }],
            submits: vec![Submit {
                frame: 0,
                lists: vec![0, MISSING],
                deltas: vec![Delta {
                    res: 2,
                    at: 4096,
                    len: 8192,
                    file: 0,
                }],
                views: vec![(6, 3, view())],
            }],
            contents: vec![Content {
                res: 2,
                first: 0,
                count: 3,
                len: 100,
                file: ZERO,
            }],
            presents: vec![Present {
                submits: 1,
                res: 2,
                width: 4,
                height: 5,
                format: 28,
                pitch: 256,
                file: 0,
            }],
            memory_views: MemoryViews(vec![MemoryView {
                va: 0x2_61ac_0000,
                readable: 8,
                source: source::CARD,
                at: 0,
                bytes: Blob(vec![1, 2, 3, 4, 5, 6, 7, 8]),
            }]),
            queues: vec![
                Queue {
                    id: 0,
                    kind: 0,
                    node: 0,
                },
                Queue {
                    id: 1,
                    kind: 1,
                    node: 0,
                },
            ],
            events: vec![
                Event::Draw { submit: 0 },
                Event::Other {
                    queue: 1,
                    frame: 0,
                    lists: vec![0],
                },
            ],
            edges: vec![
                Edge {
                    at: 1,
                    wait: 0,
                    queue: 1,
                    fence: 3,
                    value: 7,
                },
                Edge {
                    at: 2,
                    wait: 1,
                    queue: 0,
                    fence: 3,
                    value: 7,
                },
            ],
        };
        there_and_back(&frame);
        // The orders are kept: events, and edges against the events.
        assert_eq!(frame.events[1], Event::Other { queue: 1, frame: 0, lists: vec![0] });
        assert_eq!(frame.edges[1].at, 2);
        assert!(frame.edges[1].is_wait());
        assert_eq!(waits_without_signal(&frame.edges), 0);
        // A wait for a value no signal before it reaches is a capture that
        // does not hold the work the frame waits for.
        assert_eq!(waits_without_signal(&frame.edges[1..]), 1);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("frame.bin");
        frame.write(&path).unwrap();
        assert_eq!(Frame::read(&path).unwrap(), frame);
        // A capture of version 3 (no queues, events or edges) reads as one
        // drawing queue with a drawing event per submission.
        let v3 = FrameV3 {
            adapter: frame.adapter.clone(),
            vendor: frame.vendor,
            device: frame.device,
            notes: frame.notes.clone(),
            heaps: frame.heaps.clone(),
            resources: frame.resources.clone(),
            roots: frame.roots.clone(),
            codes: frame.codes.clone(),
            pipelines: frame.pipelines.clone(),
            signatures: frame.signatures.clone(),
            descriptor_heaps: frame.descriptor_heaps.clone(),
            query_heaps: frame.query_heaps.clone(),
            lists: frame.lists.clone(),
            submits: frame.submits.clone(),
            contents: frame.contents.clone(),
            presents: frame.presents.clone(),
            memory_views: frame.memory_views.clone(),
        };
        let mut older = MAGIC.to_vec();
        3u32.put(&mut older);
        v3.put(&mut older);
        std::fs::write(&path, &older).unwrap();
        let read = Frame::read(&path).unwrap();
        assert_eq!(read.queues.len(), 1);
        assert_eq!(read.queues[0].kind, 0);
        assert_eq!(read.events, vec![Event::Draw { submit: 0 }]);
        assert!(read.edges.is_empty());
        std::fs::write(&path, b"VICFRAMEnothing at all").unwrap();
        assert!(Frame::read(&path).is_err());
    }

    /// A capture of [`VERSION`] 1 has every field of [`Frame`] but the memory
    /// views; one of version 2 has them without their source. Both still read:
    /// 1 with no views (the zeros fallback of its unknown root views stays),
    /// 2 with its views taken from this process's memory.
    #[test]
    fn an_old_capture_still_reads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("frame.bin");
        let older = FrameV2 {
            adapter: "an old card".into(),
            vendor: 0x1002,
            device: 0x744c,
            notes: vec!["an old capture".into()],
            heaps: Vec::new(),
            resources: Vec::new(),
            roots: Vec::new(),
            codes: Vec::new(),
            pipelines: Vec::new(),
            signatures: Vec::new(),
            descriptor_heaps: Vec::new(),
            query_heaps: Vec::new(),
            lists: vec![List {
                kind: 0,
                commands: Blob(vec![1, 1, 2, 3, 4]),
            }],
            submits: vec![Submit {
                frame: 0,
                lists: vec![0],
                deltas: Vec::new(),
                views: Vec::new(),
            }],
            contents: Vec::new(),
            presents: Vec::new(),
            memory_views: vec![MemoryViewV2 {
                va: 0x2_61ac_0000,
                readable: 4,
                bytes: Blob(vec![1, 2, 3, 4]),
            }],
        };
        // The fields both old layouts have, in order.
        let fields = |f: &FrameV2, out: &mut Vec<u8>| {
            f.adapter.put(out);
            f.vendor.put(out);
            f.device.put(out);
            f.notes.put(out);
            f.heaps.put(out);
            f.resources.put(out);
            f.roots.put(out);
            f.codes.put(out);
            f.pipelines.put(out);
            f.signatures.put(out);
            f.descriptor_heaps.put(out);
            f.query_heaps.put(out);
            f.lists.put(out);
            f.submits.put(out);
            f.contents.put(out);
            f.presents.put(out);
        };
        // A version 1 recorder wrote every field but the memory views.
        let mut one = MAGIC.to_vec();
        1u32.put(&mut one);
        fields(&older, &mut one);
        std::fs::write(&path, &one).unwrap();
        let read = Frame::read(&path).unwrap();
        assert_eq!(read.memory_views, MemoryViews(Vec::new()));
        assert_eq!(read.lists, older.lists);
        assert_eq!(read.submits, older.submits);
        // A version 2 recorder wrote them too, without a source.
        let mut two = MAGIC.to_vec();
        2u32.put(&mut two);
        fields(&older, &mut two);
        older.memory_views.put(&mut two);
        std::fs::write(&path, &two).unwrap();
        let read = Frame::read(&path).unwrap();
        let expected: Frame = older.clone().into();
        assert_eq!(read.memory_views, expected.memory_views);
        assert_eq!(read.memory_views.0[0].source, source::PC);
        assert_eq!(read, expected);
        // A version the reader does not know is refused.
        let mut newer = MAGIC.to_vec();
        (VERSION + 1).put(&mut newer);
        newer.extend_from_slice(&two[12..]);
        std::fs::write(&path, &newer).unwrap();
        assert!(Frame::read(&path).is_err());
        // A memory view comes back whole, and cut anywhere it is refused.
        for said in [source::PC, source::CARD] {
            there_and_back(&MemoryView {
                va: 0x1_0000,
                readable: 2,
                source: said,
                at: 0x5a3df80,
                bytes: Blob(vec![7, 8, 9]),
            });
        }
        let views = MemoryViews(vec![MemoryView {
            va: 0x1_0000,
            readable: 3,
            source: source::CARD,
            at: 0,
            bytes: Blob(vec![7, 8, 9]),
        }]);
        let mut out = Vec::new();
        views.put(&mut out);
        assert_eq!(MemoryViews::get(&mut Dec::new(&out)).unwrap(), views);
        // A list with none is still there (unlike one read off an old capture,
        // which ends before the field).
        let mut out = Vec::new();
        MemoryViews(Vec::new()).put(&mut out);
        assert!(!out.is_empty(), "a capture writes the empty list too");
    }

    /// A views file comes back whole, with the memory of root views keyed by
    /// their buffer and offset and the zeros marker of one the capture could
    /// not take.
    #[test]
    fn a_views_file_comes_back() {
        let views = Views {
            roots: vec![
                RootMemory {
                    res: 241,
                    offset: 0,
                    readable: 16,
                    source: source::CARD,
                    at: 0x6dd_ba0,
                    bytes: Blob(vec![4, 0, 0, 0, 1, 0, 0, 0]),
                },
                RootMemory {
                    res: 54840,
                    offset: 0x20,
                    readable: 0,
                    source: source::ZEROS,
                    at: 0,
                    bytes: Blob(Vec::new()),
                },
            ],
        };
        there_and_back(&RootMemory {
            res: 7,
            offset: 8,
            readable: 2,
            source: source::CARD,
            at: 16,
            bytes: Blob(vec![1, 2]),
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("views.bin");
        views.write(&path).unwrap();
        assert_eq!(Views::read(&path).unwrap(), views);
        std::fs::write(&path, b"VICVIEWSnothing at all").unwrap();
        assert!(Views::read(&path).is_err());
        // A version the reader does not know is refused.
        let mut newer = VIEWS_MAGIC.to_vec();
        (VIEWS_VERSION + 1).put(&mut newer);
        views.put(&mut newer);
        std::fs::write(&path, &newer).unwrap();
        assert!(Views::read(&path).is_err());
        assert_eq!(source::ZEROS, 2, "the marker a capture of this build writes");
    }
}
