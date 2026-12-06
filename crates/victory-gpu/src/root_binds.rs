//! Whether the host command list holds a root argument already, so that the
//! same descriptor table, root CBV/SRV/UAV or root constants bound to the
//! same root slot again are not set on it (`VICTORY_ROOT_BIND_CACHE`; `=0`:
//! every one is set, as before the cache).
//!
//! A bind is skipped only when its value is bit-identical to the one the list
//! was last given for that parameter and the type is the same (a descriptor
//! table, a constant buffer view, a shader resource view, an unordered access
//! view, or constants). D3D12 keeps a root argument until that parameter is
//! set again, another root signature is set, or the list is reset, so the two
//! calls would leave the list in the same state.
//!
//! A descriptor table is a GPU address in a shader-visible heap, not the
//! descriptors themselves: the card reads the heap when it runs the draw. A
//! table the title bound again after rewriting its descriptors in place is
//! therefore still skipped correctly: the list already points at that
//! address, and the address now shows the rewritten descriptors. The cache
//! compares the handle, never the descriptors behind it (and must not: it
//! cannot see them, and would only re-bind for nothing).
//!
//! The signature the cache goes by is the host one, which comes with the
//! translated pipeline (the title's own signatures are not what our host
//! lists set): another signature, a change of heaps (a signature with
//! directly indexed heaps is set after them), or the list's reset clears
//! every argument.

/// What a root parameter is set to with a GPU address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RootKind {
    Cbv,
    Srv,
    Uav,
    /// A descriptor table (a one-view one: `root_uav`, `root_srv_table`).
    Table,
}

/// A root argument to be set on the host list.
#[derive(Clone, Copy, Debug)]
pub(crate) enum HostArg<'a> {
    Constants(&'a [u32]),
    View(RootKind, u64),
}

/// What the host list holds in a root parameter, as far as it is known.
#[derive(Clone, Debug, Default, PartialEq)]
enum Held {
    #[default]
    Unknown,
    Inline([u32; 16], u8),
    Constants(Vec<u32>),
    View(RootKind, u64),
}

/// What the host list holds in each root parameter of one of our root
/// signatures (graphics or compute), as `State::bind` set them: a draw sets
/// them all, and the next draw mostly the same values again (in D3D12 a root
/// argument stays set until the list sets that parameter or another root
/// signature). Forgotten whenever `bind` sets the root signature (a change of
/// signature leaves no root argument set: `set_signature`), when a parameter
/// is set beside it (`forget`), for a new host list (`reset`, which
/// `State::replay` does), and with the title's reset of its list (a new
/// `State`, and so a new cache).
#[derive(Debug, Default)]
pub(crate) struct RootBinds {
    /// What each root parameter holds, by parameter number. Grown as
    /// parameters are set: the values of a pipeline's signature.
    held: Vec<Held>,
    /// The host root signature the list holds (0: none known).
    signature: usize,
}

impl RootBinds {
    /// Whether `param` holds `arg` already and the cache is on (`skip`): then
    /// it need not be set. Else it is taken to hold `arg` from here on (the
    /// caller sets it). `skip` is the switch, checked by the caller so that
    /// the cache itself stays pure and testable.
    pub(crate) fn holds(&mut self, param: u32, arg: HostArg<'_>, skip: bool) -> bool {
        let at = param as usize;
        if self.held.len() <= at {
            self.held.resize_with(at + 1, Held::default);
        }
        let held = &mut self.held[at];
        let same = match (&*held, arg) {
            (Held::Inline(buf, n), HostArg::Constants(v)) => &buf[..usize::from(*n)] == v,
            (Held::Constants(c), HostArg::Constants(v)) => c[..] == *v,
            (Held::View(kind, gpu), HostArg::View(k, g)) => (*kind, *gpu) == (k, g),
            _ => false,
        };
        if same && skip {
            return true;
        }
        match (held, arg) {
            (Held::Inline(buf, n), HostArg::Constants(v)) if v.len() <= 16 => {
                buf[..v.len()].copy_from_slice(v);
                *n = v.len() as u8;
            }
            (held, HostArg::Constants(v)) if v.len() <= 16 => {
                let mut buf = [0u32; 16];
                buf[..v.len()].copy_from_slice(v);
                *held = Held::Inline(buf, v.len() as u8);
            }
            (Held::Constants(c), HostArg::Constants(v)) => {
                c.clear();
                c.extend_from_slice(v);
            }
            (held, HostArg::Constants(v)) => *held = Held::Constants(v.to_vec()),
            (held, HostArg::View(kind, gpu)) => *held = Held::View(kind, gpu),
        }
        false
    }

    /// `param` was set beside [`RootBinds::holds`] (a single 32-bit constant,
    /// say): what the list holds there is not known any more.
    pub(crate) fn forget(&mut self, param: u32) {
        if let Some(held) = self.held.get_mut(param as usize) {
            *held = Held::Unknown;
        }
    }

    /// The list is given root signature `signature`: true if it is another
    /// one than the list had (or none was known), in which case every root
    /// argument is forgotten. Setting the same signature again is not a
    /// change: what the list holds stays valid.
    pub(crate) fn set_signature(&mut self, signature: usize) -> bool {
        if self.signature == signature {
            return false;
        }
        self.signature = signature;
        self.held.clear();
        true
    }

    /// The list's root signature is not known any more (a pass of ours bound
    /// its own): the next [`RootBinds::set_signature`] sets ours again and
    /// every root argument with it.
    pub(crate) fn forget_signature(&mut self) {
        self.signature = 0;
        self.held.clear();
    }

    /// A new (reset) command list holds no root signature and no root
    /// argument. The places of the arguments stay (the cache is made anew
    /// empty by a new `State` otherwise; here a list's reset keeps them).
    pub(crate) fn reset(&mut self) {
        self.held.clear();
        self.signature = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::{HostArg, RootBinds, RootKind};

    /// A table bound twice with the same handle is set once.
    #[test]
    fn the_same_table_bound_twice_is_skipped() {
        let mut binds = RootBinds::default();
        assert!(!binds.holds(0, HostArg::View(RootKind::Table, 0x1_0000), true));
        assert!(binds.holds(0, HostArg::View(RootKind::Table, 0x1_0000), true));
    }

    /// A table bound again after its descriptors were rewritten in place is
    /// still skipped: the handle is the same, and the card reads the
    /// rewritten descriptors from the heap when it runs the draw (`mod`
    /// documentation). This is the alias case: `descriptors` below changes,
    /// the handle does not.
    #[test]
    fn a_table_is_skipped_even_when_its_descriptors_were_rewritten_in_place() {
        let mut binds = RootBinds::default();
        let table = 0x2_0000;
        let mut descriptors = [[0u32; 4]; 2];
        assert!(!binds.holds(3, HostArg::View(RootKind::Table, table), true));
        // The title writes the heap the table points into; the handle it
        // binds again is the same one.
        descriptors[1][0] = 0xdead_beef;
        assert!(
            binds.holds(3, HostArg::View(RootKind::Table, table), true),
            "same handle: the list already points at the rewritten heap"
        );
        // (The bind is not skipped because the descriptors were compared:
        // only the handle is known here; the heap itself is the card's to
        // read.)
        assert_eq!(descriptors[1][0], 0xdead_beef);
    }

    /// Another handle for the same slot is set, and so is another type at the
    /// same handle.
    #[test]
    fn another_handle_or_type_is_bound() {
        let mut binds = RootBinds::default();
        assert!(!binds.holds(2, HostArg::View(RootKind::Srv, 0x1000), true));
        assert!(!binds.holds(2, HostArg::View(RootKind::Srv, 0x1100), true), "another address");
        assert!(binds.holds(2, HostArg::View(RootKind::Srv, 0x1100), true));
        assert!(!binds.holds(2, HostArg::View(RootKind::Cbv, 0x1100), true), "another type");
        assert!(binds.holds(2, HostArg::View(RootKind::Cbv, 0x1100), true));
        // A table is a type of its own too.
        assert!(!binds.holds(2, HostArg::View(RootKind::Table, 0x1100), true));
        assert!(!binds.holds(2, HostArg::Constants(&[0x1100]), true), "constants where a view was");
        assert!(!binds.holds(2, HostArg::View(RootKind::Table, 0x1100), true), "a view where constants were");
    }

    /// A different root slot is bound whatever the slot beside it holds.
    #[test]
    fn another_slot_is_bound() {
        let mut binds = RootBinds::default();
        assert!(!binds.holds(0, HostArg::View(RootKind::Table, 0x3000), true));
        assert!(binds.holds(0, HostArg::View(RootKind::Table, 0x3000), true));
        assert!(!binds.holds(1, HostArg::View(RootKind::Table, 0x3000), true));
        assert!(binds.holds(1, HostArg::View(RootKind::Table, 0x3000), true));
        assert!(binds.holds(0, HostArg::View(RootKind::Table, 0x3000), true), "slot 0 left as it was");
    }

    /// Constants are compared word for word: the same values are skipped,
    /// one word different is set.
    #[test]
    fn constants_are_compared_bit_for_bit() {
        let mut binds = RootBinds::default();
        assert!(!binds.holds(4, HostArg::Constants(&[0x3f80_0000, 0, 1]), true));
        assert!(binds.holds(4, HostArg::Constants(&[0x3f80_0000, 0, 1]), true));
        assert!(!binds.holds(4, HostArg::Constants(&[0x3f80_0000, 0, 2]), true), "one word");
        assert!(!binds.holds(4, HostArg::Constants(&[0x3f80_0000, 0]), true), "fewer");
        // (-0.0 and 0.0 are different words, and different root constants.)
        assert!(!binds.holds(5, HostArg::Constants(&[0x8000_0000]), true));
        assert!(!binds.holds(5, HostArg::Constants(&[0]), true));
    }

    /// A reset command list holds nothing: the next bind is set.
    #[test]
    fn a_reset_list_keeps_nothing() {
        let mut binds = RootBinds::default();
        binds.set_signature(0x1000);
        assert!(!binds.holds(0, HostArg::View(RootKind::Table, 0x4000), true));
        assert!(binds.holds(0, HostArg::View(RootKind::Table, 0x4000), true));
        binds.reset();
        assert!(!binds.holds(0, HostArg::View(RootKind::Table, 0x4000), true), "the list is new");
    }

    /// Another command list is another cache: what one list holds says
    /// nothing of what the other was given.
    #[test]
    fn another_command_list_binds_its_own() {
        let mut first = RootBinds::default();
        let mut second = RootBinds::default();
        first.set_signature(0x1000);
        assert!(!first.holds(0, HostArg::View(RootKind::Table, 0x4000), true));
        assert!(first.holds(0, HostArg::View(RootKind::Table, 0x4000), true));
        assert!(!second.holds(0, HostArg::View(RootKind::Table, 0x4000), true), "another list");
    }

    /// A root signature change forgets every parameter; the same signature
    /// set again does not.
    #[test]
    fn a_root_signature_change_clears() {
        let mut binds = RootBinds::default();
        assert!(binds.set_signature(0x5000), "the first signature is a change from none");
        assert!(!binds.holds(0, HostArg::View(RootKind::Table, 0x6000), true));
        assert!(!binds.holds(1, HostArg::Constants(&[7, 8]), true));
        assert!(!binds.set_signature(0x5000), "the same signature again");
        assert!(binds.holds(0, HostArg::View(RootKind::Table, 0x6000), true), "kept");
        assert!(binds.holds(1, HostArg::Constants(&[7, 8]), true), "kept");
        assert!(binds.set_signature(0x5100), "another signature");
        assert!(!binds.holds(0, HostArg::View(RootKind::Table, 0x6000), true), "forgotten");
        assert!(!binds.holds(1, HostArg::Constants(&[7, 8]), true), "forgotten");
    }

    /// A signature forgotten beside the cache (a pass of ours set its own)
    /// is set again, and the arguments with it.
    #[test]
    fn forgetting_the_signature_forgets_the_arguments() {
        let mut binds = RootBinds::default();
        binds.set_signature(0x7000);
        assert!(!binds.holds(0, HostArg::View(RootKind::Uav, 0x8000), true));
        assert!(binds.holds(0, HostArg::View(RootKind::Uav, 0x8000), true));
        binds.forget_signature();
        assert!(binds.set_signature(0x7000), "the list no longer has it");
        assert!(!binds.holds(0, HostArg::View(RootKind::Uav, 0x8000), true));
    }

    /// `forget` marks one parameter unknown without touching the others.
    #[test]
    fn a_parameter_set_beside_the_cache_is_forgotten() {
        let mut binds = RootBinds::default();
        assert!(!binds.holds(1, HostArg::Constants(&[1, 2]), true));
        assert!(!binds.holds(2, HostArg::Constants(&[3, 4]), true));
        binds.forget(1);
        assert!(!binds.holds(1, HostArg::Constants(&[1, 2]), true));
        assert!(binds.holds(2, HostArg::Constants(&[3, 4]), true), "slot 2 kept");
        binds.forget(40);
    }

    /// With the switch off every bind is set, whatever the list holds.
    #[test]
    fn with_the_cache_off_every_bind_is_set() {
        let mut binds = RootBinds::default();
        for _ in 0..3 {
            assert!(!binds.holds(0, HostArg::View(RootKind::Table, 0x9000), false));
            assert!(!binds.holds(1, HostArg::Constants(&[1, 2, 3]), false));
        }
        // (What it was given last is still known: turning the switch on
        // again starts skipping at the next matching bind. `VICTORY_AB`.)
        assert!(binds.holds(0, HostArg::View(RootKind::Table, 0x9000), true));
    }
}
