//! Late-stage RDNA4 DXIL optimization passes split out of [`super`] to keep
//! each source file within the repository size policy.

use std::collections::{HashMap, HashSet};

use super::*;

impl Module {
    /// Vector `normalize()` legacy-mul factor hoisting (D3b, under `finite_reads`):
    /// when `>= 2` legacy products `select(c == 0, 0, c * r)` share the same
    /// `r = rsqrt(dot)` (with `dot = sum_of_squares` of finite values including
    /// `c`) or `r = k / s` (with `s = sum_of_nonneg` of finite values including
    /// `c`), hoist ONE `r_safe = select(dot > 0.0, r, 0.0)` right after `r` and
    /// replace every grouped legacy select with plain `c * r_safe`.
    ///
    /// Strictly requires `finite_data(c, nf)` and finite radicand/divisor (never
    /// hoists non-finite `OR`-check products where `±inf * 0.0` must stay `0.0`).
    pub(super) fn hoist_normalised_legacy_muls(&mut self) -> bool {
        if !self.finite_reads || self.legacy.is_empty() || self.blocks.is_empty() {
            return false;
        }
        let (nf_vec, mn_vec, _) = self.nonfinite_and_nan();
        let nf = nf_vec.as_slice();
        let mn = mn_vec.as_slice();

        let mut inst_block: Vec<Option<usize>> = vec![None; self.insts.len()];
        for (bi, blk) in self.blocks.iter().enumerate() {
            for &id in &blk.body {
                inst_block[id as usize] = Some(bi);
            }
        }

        #[derive(Clone, Copy)]
        enum RMod {
            Direct,
            Neg,
            Scale(V),
            NegScale(V),
        }

        let unwrap_fneg = |s: &Self, mut v: V| -> (V, bool) {
            let mut neg = false;
            for _ in 0..4 {
                v = s.strip(v);
                if let V::Inst(i) = v
                    && let Op::Bin(Bin::Sub, z, inner) = s.insts[i as usize].op
                    && s.float_k(z) == Some(0.0)
                {
                    neg = !neg;
                    v = inner;
                    continue;
                }
                break;
            }
            (v, neg)
        };

        let direct_rsqrt = |s: &Self, v: V| -> Option<(u32, V, bool)> {
            let (base, neg) = unwrap_fneg(s, v);
            let V::Inst(j) = base else { return None };
            match &s.insts[j as usize].op {
                Op::Call(_, args) if args.len() == 2 && s.int_k(args[0]).is_some_and(|k| k.1 == 25) => {
                    Some((j, args[1], neg))
                }
                Op::Call(_, args) if args.len() == 2 && s.int_k(args[0]).is_some_and(|k| k.1 == 6) => {
                    // `FAbs(rsqrt(s))` == `rsqrt(s)` for `s > 0`, and `0` for `r_safe = 0`.
                    let (inner, _) = unwrap_fneg(s, args[1]);
                    let V::Inst(rj) = inner else { return None };
                    match &s.insts[rj as usize].op {
                        Op::Call(_, rargs)
                            if rargs.len() == 2 && s.int_k(rargs[0]).is_some_and(|k| k.1 == 25) =>
                        {
                            Some((rj, rargs[1], neg))
                        }
                        _ => None,
                    }
                }
                _ => None,
            }
        };

        let match_rsqrt = |s: &Self, x: V| -> Option<(u32, V, RMod)> {
            if let Some((rj, dot, neg)) = direct_rsqrt(s, x) {
                return Some((rj, dot, if neg { RMod::Neg } else { RMod::Direct }));
            }
            let (base, outer_neg) = unwrap_fneg(s, x);
            let cur = match base {
                V::Inst(j) => match s.insts[j as usize].op {
                    Op::Select(_, z, inner) if s.legacy.contains(&j) && s.float_k(z) == Some(0.0) => inner,
                    _ => V::Inst(j),
                },
                other => other,
            };
            let (cur, inner_neg) = unwrap_fneg(s, cur);
            if let V::Inst(j) = cur
                && let Op::Bin(Bin::Mul, a, b) = s.insts[j as usize].op
            {
                if let Some((rj, dot, rneg)) = direct_rsqrt(s, a)
                    && s.finite_data(b, nf)
                {
                    let neg = outer_neg ^ inner_neg ^ rneg;
                    return Some((rj, dot, if neg { RMod::NegScale(b) } else { RMod::Scale(b) }));
                }
                if let Some((rj, dot, rneg)) = direct_rsqrt(s, b)
                    && s.finite_data(a, nf)
                {
                    let neg = outer_neg ^ inner_neg ^ rneg;
                    return Some((rj, dot, if neg { RMod::NegScale(a) } else { RMod::Scale(a) }));
                }
            }
            None
        };

        let match_rcp = |s: &Self, x: V| -> Option<(u32, V, RMod)> {
            let (base, neg) = unwrap_fneg(s, x);
            let V::Inst(j) = base else { return None };
            match &s.insts[j as usize].op {
                Op::Bin(Bin::SDiv | Bin::UDiv, num, den)
                    if matches!(s.types[s.insts[j as usize].ty.0 as usize], TypeDef::Float)
                        && s.float_k(*num).is_some_and(|k| k.is_finite()) =>
                {
                    Some((j, *den, if neg { RMod::Neg } else { RMod::Direct }))
                }
                _ => None,
            }
        };

        // Group key: `base_id` (`rsqrt` or `fdiv` inst id) -> `(denom_val, members)`.
        // Member: `(select_id, mul_id, c_val, rmod)`.
        let mut groups: std::collections::BTreeMap<u32, (V, Vec<(u32, u32, V, RMod)>)> =
            std::collections::BTreeMap::new();
        // Non-NaN (possibly `±inf`) `normalize()` groups: share ONE
        // `valid = (dot > 0.0) & (dot <= f32::MAX)` (or `dot <= f32::MAX` when
        // `dot` adds a positive epsilon) and rewrite each member to
        // `select(valid, c * r, 0.0)`.
        let mut non_nan_groups: std::collections::BTreeMap<u32, (V, Vec<(u32, u32)>)> =
            std::collections::BTreeMap::new();

        for blk in &self.blocks {
            for &s_i in &blk.body {
                if !self.legacy.contains(&s_i) {
                    continue;
                }
                let Op::Select(_, zero, V::Inst(mi)) = self.insts[s_i as usize].op else {
                    continue;
                };
                if self.float_k(zero) != Some(0.0) {
                    continue;
                }
                let Op::Bin(Bin::Mul, p, q) = self.insts[mi as usize].op else {
                    continue;
                };
                if !matches!(self.types[self.insts[s_i as usize].ty.0 as usize], TypeDef::Float) {
                    continue;
                }

                // Family A: `c * rsqrt(dot)`
                let rsqrt_match = match (match_rsqrt(self, p), match_rsqrt(self, q)) {
                    (_, Some((rj, dot, rmod))) => Some((p, rj, dot, rmod)),
                    (Some((rj, dot, rmod)), _) => Some((q, rj, dot, rmod)),
                    _ => None,
                };
                if let Some((c, rj, dot, rmod)) = rsqrt_match {
                    if inst_block[rj as usize].is_none()
                        || !matches!(self.types[self.insts[rj as usize].ty.0 as usize], TypeDef::Float)
                    {
                        continue;
                    }
                    let mut squares = Vec::new();
                    if self.finite_data(c, nf) && self.sum_of_squares(dot, nf, &mut squares, 8) {
                        let unwrap_legacy_mul = |v: V| -> V {
                            let s = self.strip_sign(v);
                            if let V::Inst(ci) = s
                                && self.legacy.contains(&ci)
                                && let Op::Select(_, z, inner) = self.insts[ci as usize].op
                                && self.float_k(z) == Some(0.0)
                            {
                                self.strip_sign(inner)
                            } else {
                                s
                            }
                        };
                        let matches_sq =
                            |u: V| squares.contains(&self.strip(u)) || squares.contains(&self.strip_sign(u));
                        let ok = matches_sq(c)
                            || (match unwrap_legacy_mul(c) {
                                V::Inst(ci) => match self.insts[ci as usize].op {
                                    Op::Bin(Bin::Mul, a, b) => {
                                        (matches_sq(a) && self.finite_data(b, nf))
                                            || (matches_sq(b) && self.finite_data(a, nf))
                                    }
                                    _ => false,
                                },
                                _ => false,
                            });
                        if ok {
                            groups
                                .entry(rj)
                                .or_insert_with(|| (dot, Vec::new()))
                                .1
                                .push((s_i, mi, c, rmod));
                        }
                        continue;
                    }
                    // Non-NaN `normalize()` (allows `±inf` components, e.g. `lightPos - worldPos`
                    // or `1/d` inputs): under `0 < dot <= f32::MAX`, every squared component `c`
                    // satisfies `|c| <= sqrt(f32::MAX)` and `rsqrt(dot) <= rsqrt(2^-149) < 3e22`,
                    // so `c * r` is strictly finite and bit-identical to the legacy product;
                    // when `dot == 0` or `dot == +inf`, `valid == false` yields `+0.0`.
                    let rmod_safe = match rmod {
                        RMod::Direct | RMod::Neg => true,
                        RMod::Scale(k) | RMod::NegScale(k) => {
                            let fin_k = |v: V| {
                                self.float_k(v)
                                    .is_some_and(|kv| kv.is_finite() && kv.abs() <= 1e15)
                            };
                            fin_k(k)
                                || matches!(
                                    self.strip(k),
                                    V::Inst(ki) if matches!(
                                        self.insts[ki as usize].op,
                                        Op::Select(_, a, b) if fin_k(a) && fin_k(b)
                                    )
                                )
                                || self.bounded_in(k, 4, true).is_some_and(|e| e <= 50.0)
                        }
                    };
                    squares.clear();
                    if rmod_safe
                        && self.non_nan_data(c, nf, mn)
                        && self.sum_of_squares_in(dot, nf, Some(mn), &mut squares, 8)
                        && (squares.contains(&self.strip(c)) || squares.contains(&self.strip_sign(c)))
                    {
                        non_nan_groups
                            .entry(rj)
                            .or_insert_with(|| (dot, Vec::new()))
                            .1
                            .push((s_i, mi));
                    }
                    continue;
                }

                // Family B: `c * (k / s)`
                let rcp_match = match (match_rcp(self, p), match_rcp(self, q)) {
                    (_, Some((dj, denom, rmod))) => Some((p, dj, denom, rmod)),
                    (Some((dj, denom, rmod)), _) => Some((q, dj, denom, rmod)),
                    _ => None,
                };
                if let Some((c, dj, denom, rmod)) = rcp_match {
                    if inst_block[dj as usize].is_none() || !self.finite_data(c, nf) {
                        continue;
                    }
                    // Family B: `c * (k / s)` where `s = sum_of_nonneg` including `c`.
                    // Family C: `c * (k / d)` where `d = uitofp(...)` (so `d == 0` or `d >= 1`,
                    // making `k / d` finite whenever `d > 0`) and `c` contains finite factor `d`
                    // (so `d == 0 => c == 0`, making `c * select(d > 0, k / d, 0)` bit-exact).
                    let mut terms = Vec::new();
                    let base = self.strip_sign(c);
                    let mut rcp_ok = self.sum_of_nonneg(denom, nf, &mut terms, 8)
                        && (terms.contains(&self.strip(c)) || terms.contains(&base));
                    let strip_lane_read = |mut v: V| -> V {
                        for _ in 0..4 {
                            v = self.strip(v);
                            let V::Inst(vi) = v else { break };
                            match &self.insts[vi as usize].op {
                                Op::Call(_, args)
                                    if args.len() >= 2
                                        && matches!(
                                            self.int_k(args[0]),
                                            Some((32, 117 | 118 | 122 | 123))
                                        ) =>
                                {
                                    v = args[1];
                                }
                                _ => break,
                            }
                        }
                        self.strip(v)
                    };
                    if !rcp_ok
                        && let V::Inst(di) = strip_lane_read(denom)
                        && matches!(self.insts[di as usize].op, Op::Cast(Cast::UiToFp, _))
                    {
                        fn has_finite_factor(
                            m: &Module,
                            v: V,
                            target: V,
                            nf: &[bool],
                            depth: u32,
                        ) -> bool {
                            let s = m.strip_sign(v);
                            if s == target {
                                return true;
                            }
                            if depth == 0 {
                                return false;
                            }
                            let inner = if let V::Inst(ci) = s
                                && m.legacy.contains(&ci)
                                && let Op::Select(_, z, iv) = m.insts[ci as usize].op
                                && m.float_k(z) == Some(0.0)
                            {
                                m.strip_sign(iv)
                            } else {
                                s
                            };
                            if let V::Inst(ci) = inner
                                && let Op::Bin(Bin::Mul, a, b) = m.insts[ci as usize].op
                            {
                                return (has_finite_factor(m, a, target, nf, depth - 1)
                                    && m.finite_data(b, nf))
                                    || (has_finite_factor(m, b, target, nf, depth - 1)
                                        && m.finite_data(a, nf));
                            }
                            false
                        }
                        let sdenom = self.strip(denom);
                        rcp_ok = has_finite_factor(self, c, sdenom, nf, 4)
                            || (sdenom != V::Inst(di)
                                && has_finite_factor(self, c, V::Inst(di), nf, 4));
                    }
                    if rcp_ok {
                        groups
                            .entry(dj)
                            .or_insert_with(|| (denom, Vec::new()))
                            .1
                            .push((s_i, mi, c, rmod));
                    }
                }
            }
        }

        let mut insert_after: HashMap<u32, Vec<u32>> = HashMap::new();
        let mut insert_before: HashMap<u32, Vec<u32>> = HashMap::new();
        let mut touched_blocks: HashSet<usize> = HashSet::new();
        let mut changed = false;

        let i1_ty = self.int(1);
        let zero_f = self.f32(0);
        let max_f = self.f32(f32::MAX.to_bits());
        let fm = self.fast_math;

        for (base_id, (dot, members)) in non_nan_groups {
            if members.len() < 2 || groups.contains_key(&base_id) {
                continue;
            }
            let Some(base_blk) = inst_block[base_id as usize] else {
                continue;
            };
            let le_max_id = self.insts.len() as u32;
            self.insts.push(Inst {
                ty: i1_ty,
                op: Op::Cmp(pred::OLE, dot, max_f),
                flags: 0,
                precise: false,
            });
            let valid_id = if self.non_nan_floor(dot, nf, mn, 6).is_some_and(|lo| lo > 0.0) {
                insert_after.entry(base_id).or_default().push(le_max_id);
                le_max_id
            } else {
                let gt_zero_id = self.insts.len() as u32;
                self.insts.push(Inst {
                    ty: i1_ty,
                    op: Op::Cmp(pred::OGT, dot, zero_f),
                    flags: 0,
                    precise: false,
                });
                let and_id = self.insts.len() as u32;
                self.insts.push(Inst {
                    ty: i1_ty,
                    op: Op::Bin(Bin::And, V::Inst(gt_zero_id), V::Inst(le_max_id)),
                    flags: 0,
                    precise: false,
                });
                insert_after
                    .entry(base_id)
                    .or_default()
                    .extend([le_max_id, gt_zero_id, and_id]);
                and_id
            };
            touched_blocks.insert(base_blk);
            for (s_i, mi) in members {
                self.insts[s_i as usize].op = Op::Select(V::Inst(valid_id), V::Inst(mi), zero_f);
                self.legacy.remove(&s_i);
                LEGACY_DROPPED.set(LEGACY_DROPPED.get() + 1);
                changed = true;
            }
        }

        for (base_id, (denom, members)) in groups {
            if members.len() < 2 {
                continue;
            }
            let Some(base_blk) = inst_block[base_id as usize] else {
                continue;
            };
            let f32_ty = self.insts[base_id as usize].ty;
            let ok_id = self.insts.len() as u32;
            self.insts.push(Inst {
                ty: i1_ty,
                op: Op::Cmp(pred::OGT, denom, zero_f),
                flags: 0,
                precise: false,
            });
            let rsafe_id = self.insts.len() as u32;
            self.insts.push(Inst {
                ty: f32_ty,
                op: Op::Select(V::Inst(ok_id), V::Inst(base_id), zero_f),
                flags: 0,
                precise: false,
            });
            insert_after.entry(base_id).or_default().extend([ok_id, rsafe_id]);
            touched_blocks.insert(base_blk);

            for (s_i, mi, c, rmod) in members {
                let precise = self.insts[mi as usize].precise;
                let mflags = if fm != 0 && !precise { fm } else { 0 };
                let rhs = match rmod {
                    RMod::Direct => V::Inst(rsafe_id),
                    RMod::Neg => {
                        let nid = self.insts.len() as u32;
                        self.insts.push(Inst {
                            ty: f32_ty,
                            op: Op::Bin(Bin::Sub, zero_f, V::Inst(rsafe_id)),
                            flags: mflags,
                            precise,
                        });
                        insert_before.entry(s_i).or_default().push(nid);
                        if let Some(sb) = inst_block[s_i as usize] {
                            touched_blocks.insert(sb);
                        }
                        V::Inst(nid)
                    }
                    RMod::Scale(k) => {
                        let sid = self.insts.len() as u32;
                        self.insts.push(Inst {
                            ty: f32_ty,
                            op: Op::Bin(Bin::Mul, k, V::Inst(rsafe_id)),
                            flags: mflags,
                            precise,
                        });
                        insert_before.entry(s_i).or_default().push(sid);
                        if let Some(sb) = inst_block[s_i as usize] {
                            touched_blocks.insert(sb);
                        }
                        V::Inst(sid)
                    }
                    RMod::NegScale(k) => {
                        let sid = self.insts.len() as u32;
                        self.insts.push(Inst {
                            ty: f32_ty,
                            op: Op::Bin(Bin::Mul, k, V::Inst(rsafe_id)),
                            flags: mflags,
                            precise,
                        });
                        let nid = self.insts.len() as u32;
                        self.insts.push(Inst {
                            ty: f32_ty,
                            op: Op::Bin(Bin::Sub, zero_f, V::Inst(sid)),
                            flags: mflags,
                            precise,
                        });
                        insert_before.entry(s_i).or_default().extend([sid, nid]);
                        if let Some(sb) = inst_block[s_i as usize] {
                            touched_blocks.insert(sb);
                        }
                        V::Inst(nid)
                    }
                };
                self.insts[s_i as usize].op = Op::Bin(Bin::Mul, c, rhs);
                self.insts[s_i as usize].flags = mflags;
                self.insts[s_i as usize].precise = precise;
                self.legacy.remove(&s_i);
                LEGACY_DROPPED.set(LEGACY_DROPPED.get() + 1);
                changed = true;
            }
        }

        if changed {
            for bi in touched_blocks {
                let old = std::mem::take(&mut self.blocks[bi].body);
                let mut new_body = Vec::with_capacity(old.len() + 8);
                for id in old {
                    if let Some(pre) = insert_before.remove(&id) {
                        new_body.extend(pre);
                    }
                    new_body.push(id);
                    if let Some(post) = insert_after.remove(&id) {
                        new_body.extend(post);
                    }
                }
                self.blocks[bi].body = new_body;
            }
            self.nonfinite_cache = None;
        }
        changed
    }

    /// Collects disjuncts of a boolean `Bin::Or` tree up to `depth`.
    pub(super) fn collect_or_terms(&self, v: V, out: &mut Vec<V>, depth: u32) {
        if depth == 0 {
            out.push(v);
            return;
        }
        if let V::Inst(i) = v
            && let Op::Bin(Bin::Or, a, b) = self.insts[i as usize].op
        {
            self.collect_or_terms(a, out, depth - 1);
            self.collect_or_terms(b, out, depth - 1);
            return;
        }
        out.push(v);
    }

    /// Collects candidate 32-bit values `cand` that are guaranteed unsigned upper
    /// bounds of `((raw >> sh) & m)` (i.e. `((raw >> sh) & m) <=u cand`).
    pub(super) fn collect_shifted_bit_bounds(
        &self,
        raw: V,
        sh: u64,
        m: u64,
        facts: &Facts,
        out: &mut Vec<V>,
        depth: u32,
    ) {
        if sh == 0 {
            out.push(raw);
        }
        let Some(depth) = depth.checked_sub(1) else {
            return;
        };
        let V::Inst(i) = raw else {
            return;
        };
        match self.insts[i as usize].op {
            Op::Bin(Bin::Or, u, v) => {
                if self
                    .int_range(u, facts)
                    .is_some_and(|(_, ru)| ((ru.may_one >> sh) & m) == 0)
                {
                    self.collect_shifted_bit_bounds(v, sh, m, facts, out, depth);
                } else if self
                    .int_range(v, facts)
                    .is_some_and(|(_, rv)| ((rv.may_one >> sh) & m) == 0)
                {
                    self.collect_shifted_bit_bounds(u, sh, m, facts, out, depth);
                }
            }
            Op::Bin(Bin::Shl, x, kv) if sh > 0 => {
                if let Some((32, k)) = self.int_k(kv)
                    && k == sh
                {
                    self.collect_shifted_bit_bounds(x, 0, m, facts, out, depth);
                }
            }
            Op::Bin(Bin::And, u, v) if sh == 0 => {
                if let Some((base, _)) = match (self.int_k(u), self.int_k(v)) {
                    (None, Some((32, k))) => Some((u, k)),
                    (Some((32, k)), None) => Some((v, k)),
                    _ => None,
                } {
                    self.collect_shifted_bit_bounds(base, 0, m, facts, out, depth);
                }
            }
            _ => {}
        }
    }

    /// True if `b` is a redundant `emit_indices` vertex-index bounds check
    /// `((sel >> sh) & m) >=u nv` already implied by `a` containing `sel <s 0`
    /// where `sel = select(oob, neg_k, raw)` and `oob` already disjunctively
    /// checks a component `>=u nv` that upper-bounds `(raw >> sh) & m`.
    pub(super) fn or_implied_by_oob_select(&self, a: V, b: V, facts: &Facts) -> bool {
        let V::Inst(bi) = b else {
            return false;
        };
        let Op::Cmp(bp, b0, b1) = self.insts[bi as usize].op else {
            return false;
        };
        let (idx, nv) = match bp {
            pred::IUGE => (b0, b1),
            pred::IULE => (b1, b0),
            _ => return false,
        };
        // Match `idx = (sel >> sh) & m` or `sel & m`.
        let V::Inst(ii) = idx else {
            return false;
        };
        let Op::Bin(Bin::And, u, v) = self.insts[ii as usize].op else {
            return false;
        };
        let Some((masked_src, m)) = (match (self.int_k(u), self.int_k(v)) {
            (None, Some((32, k))) => Some((u, k)),
            (Some((32, k)), None) => Some((v, k)),
            _ => None,
        }) else {
            return false;
        };
        let (sel, sh) = match masked_src {
            V::Inst(li) => match self.insts[li as usize].op {
                Op::Bin(Bin::LShr, s, sk) => match self.int_k(sk) {
                    Some((32, k)) if k < 32 => (s, k),
                    _ => (masked_src, 0),
                },
                _ => (masked_src, 0),
            },
            _ => (masked_src, 0),
        };
        let V::Inst(si) = sel else {
            return false;
        };
        let Op::Select(oob, neg_k, raw) = self.insts[si as usize].op else {
            return false;
        };
        if !self.int_k(neg_k).is_some_and(|(bits, k)| bits == 32 && (k as i32) < 0) {
            return false;
        }
        // Verify `a` disjunctively contains `sel <s 0` (or `0 >s sel`), OR
        // covers every disjunct of `oob` (when `sel <s 0` already folded to `oob`).
        let mut a_terms = Vec::new();
        self.collect_or_terms(a, &mut a_terms, 8);
        let mut oob_terms = Vec::new();
        self.collect_or_terms(oob, &mut oob_terms, 8);
        let a_covers_oob =
            a == oob || (!oob_terms.is_empty() && oob_terms.iter().all(|t| a_terms.contains(t)));
        let has_slt0 = a_covers_oob
            || a_terms.iter().any(|&t| {
                let V::Inst(ti) = t else { return false };
                match self.insts[ti as usize].op {
                    Op::Cmp(pred::SLT, x, z) => x == sel && self.int_k(z) == Some((32, 0)),
                    Op::Cmp(pred::SGT, z, x) => x == sel && self.int_k(z) == Some((32, 0)),
                    _ => false,
                }
            });
        if !has_slt0 {
            return false;
        }
        // Collect candidate upper bounds of `(raw >> sh) & m` and check `oob`'s disjuncts.
        let mut cands = Vec::new();
        self.collect_shifted_bit_bounds(raw, sh, m, facts, &mut cands, 6);
        for t in oob_terms {
            let V::Inst(ti) = t else { continue };
            let Op::Cmp(tp, t0, t1) = self.insts[ti as usize].op else { continue };
            let (cand, lim) = match tp {
                pred::IUGE => (t0, t1),
                pred::IULE => (t1, t0),
                _ => continue,
            };
            if lim != nv {
                continue;
            }
            if cands.contains(&cand) {
                return true;
            }
            // Also match explicit `(raw >> sh) & m_check` or `Ubfe(w, sh, raw)`
            // with `m` subset of `m_check`.
            if let V::Inst(ci) = cand {
                match &self.insts[ci as usize].op {
                    Op::Bin(Bin::And, cu, cv) => {
                        if let Some((csrc, mc)) = match (self.int_k(*cu), self.int_k(*cv)) {
                            (None, Some((32, k))) => Some((*cu, k)),
                            (Some((32, k)), None) => Some((*cv, k)),
                            _ => None,
                        } && (m & !mc) == 0
                        {
                            let (craw, csh) = match csrc {
                                V::Inst(cli) => match self.insts[cli as usize].op {
                                    Op::Bin(Bin::LShr, s, sk) => match self.int_k(sk) {
                                        Some((32, k)) if k < 32 => (s, k),
                                        _ => (csrc, 0),
                                    },
                                    _ => (csrc, 0),
                                },
                                _ => (csrc, 0),
                            };
                            if craw == raw && csh == sh {
                                return true;
                            }
                        }
                    }
                    Op::Call(_, cargs)
                        if cargs.len() == 4
                            && self.int_k(cargs[0]) == Some((32, 52)) =>
                    {
                        if let (Some((32, w)), Some((32, off))) =
                            (self.int_k(cargs[1]), self.int_k(cargs[2]))
                            && (1..=31).contains(&w)
                            && off == sh
                            && cargs[3] == raw
                        {
                            let mc = (1u64 << w) - 1;
                            if (m & !mc) == 0 {
                                return true;
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        false
    }

    /// Same-block wave ballot idiom folding (D4b-2):
    /// 1. `WaveAnyTrue(cond)` (op 113) from same-block `WaveActiveBallot(cond)`
    ///    non-zero / countbits checks (lo-only gated on `wave_size == Some(32)`;
    ///    lo|hi gated on `wave_size <= Some(64)`).
    /// 2. `WaveReadLaneFirst.i32(x)` (op 118) from same-block
    ///    `WaveReadLaneAt.i32(x, firstbit_lo(WaveActiveBallot(true)))` (STRICTLY
    ///    requiring constant `true` ballot condition and same basic block so active
    ///    lane masks are identical).
    pub(super) fn fold_wave_ballot_idioms(&mut self) -> bool {
        let Some(ws) = self.wave_size else {
            return false;
        };
        if ws == 0 || ws > 64 {
            return false;
        }
        let wave32 = ws == 32;
        let mut changed = false;

        let extract_lane = |s: &Self, ballots: &HashMap<u32, V>, v: V| -> Option<(u32, u32)> {
            let V::Inst(i) = v else { return None };
            if let Op::Extract(V::Inst(bi), lane) = s.insts[i as usize].op
                && ballots.contains_key(&bi)
            {
                return Some((bi, lane));
            }
            None
        };
        let countbits_lane = |s: &Self, ballots: &HashMap<u32, V>, v: V| -> Option<(u32, u32)> {
            let V::Inst(i) = v else { return None };
            if let Op::Call(_, args) = &s.insts[i as usize].op
                && args.len() == 2
                && s.int_k(args[0]).is_some_and(|k| k.1 == 31)
            {
                return extract_lane(s, ballots, args[1]);
            }
            None
        };
        let firstbit_lo_lane = |s: &Self, ballots: &HashMap<u32, V>, v: V| -> Option<(u32, u32)> {
            let V::Inst(i) = v else { return None };
            if let Op::Call(_, args) = &s.insts[i as usize].op
                && args.len() == 2
                && s.int_k(args[0]).is_some_and(|k| k.1 == 32)
            {
                return extract_lane(s, ballots, args[1]);
            }
            None
        };
        let is_zero_cmp = |s: &Self, v: V| -> Option<(u8, V)> {
            let V::Inst(i) = v else { return None };
            if let Op::Cmp(p, a, b) = s.insts[i as usize].op
                && (p == pred::EQ || p == pred::NE)
            {
                if s.int_k(b).is_some_and(|(_, k)| k == 0) {
                    return Some((p, a));
                }
                if s.int_k(a).is_some_and(|(_, k)| k == 0) {
                    return Some((p, b));
                }
            }
            None
        };

        for bi in 0..self.blocks.len() {
            let mut ballots: HashMap<u32, V> = HashMap::new();
            let mut any_actions: Vec<(u32, V, bool)> = Vec::new(); // (cmp_id, cond, invert)
            let mut rlf_actions: Vec<(u32, V)> = Vec::new(); // (call_id, x)

            for &id in &self.blocks[bi].body {
                match &self.insts[id as usize].op {
                    Op::Call(_, args)
                        if args.len() == 2 && self.int_k(args[0]).is_some_and(|k| k.1 == 116) =>
                    {
                        ballots.insert(id, args[1]);
                    }
                    Op::Cmp(p, ca, cb) if !ballots.is_empty() && (*p == pred::NE || *p == pred::EQ) => {
                        let val = if self.int_k(*cb).is_some_and(|(_, k)| k == 0) {
                            *ca
                        } else if self.int_k(*ca).is_some_and(|(_, k)| k == 0) {
                            *cb
                        } else {
                            continue;
                        };
                        let matched_ballot = if wave32
                            && let Some((b_id, 0)) =
                                extract_lane(self, &ballots, val).or_else(|| countbits_lane(self, &ballots, val))
                        {
                            Some(b_id)
                        } else if let V::Inst(vi) = val {
                            match self.insts[vi as usize].op {
                                Op::Bin(Bin::Or, u, v) => match (
                                    extract_lane(self, &ballots, u),
                                    extract_lane(self, &ballots, v),
                                ) {
                                    (Some((b1, 0)), Some((b2, 1))) | (Some((b1, 1)), Some((b2, 0)))
                                        if b1 == b2 =>
                                    {
                                        Some(b1)
                                    }
                                    _ => None,
                                },
                                Op::Bin(Bin::Add, u, v) => match (
                                    countbits_lane(self, &ballots, u),
                                    countbits_lane(self, &ballots, v),
                                ) {
                                    (Some((b1, 0)), Some((b2, 1))) | (Some((b1, 1)), Some((b2, 0)))
                                        if b1 == b2 =>
                                    {
                                        Some(b1)
                                    }
                                    _ => None,
                                },
                                _ => None,
                            }
                        } else {
                            None
                        };
                        if let Some(b_id) = matched_ballot {
                            let cond = ballots[&b_id];
                            if self.int_bits(self.type_of(cond)) == Some(1) {
                                any_actions.push((id, cond, *p == pred::EQ));
                            }
                        }
                    }
                    Op::Call(_, args)
                        if !ballots.is_empty()
                            && args.len() == 3
                            && self.int_k(args[0]).is_some_and(|k| k.1 == 117)
                            && self.int_bits(self.insts[id as usize].ty) == Some(32) =>
                    {
                        let x = args[1];
                        let lane = args[2];
                        let matched_ballot = if wave32
                            && let Some((b_id, 0)) = firstbit_lo_lane(self, &ballots, lane)
                        {
                            Some(b_id)
                        } else if let V::Inst(si) = lane
                            && let Op::Select(clo, t_arm, f_arm) = self.insts[si as usize].op
                            && let Some((plo, lo_val)) = is_zero_cmp(self, clo)
                            && let Some((b_id, 0)) = extract_lane(self, &ballots, lo_val)
                        {
                            let (lo_res, hi_res) = if plo == pred::NE {
                                (t_arm, f_arm)
                            } else {
                                (f_arm, t_arm)
                            };
                            if firstbit_lo_lane(self, &ballots, lo_res) == Some((b_id, 0))
                                && let V::Inst(hsi) = hi_res
                                && let Op::Select(chi, ht, hf) = self.insts[hsi as usize].op
                                && let Some((phi, hi_val)) = is_zero_cmp(self, chi)
                                && extract_lane(self, &ballots, hi_val) == Some((b_id, 1))
                            {
                                let (hi_zero_arm, hi_nz_arm) = if phi == pred::EQ {
                                    (ht, hf)
                                } else {
                                    (hf, ht)
                                };
                                let zero_ok = firstbit_lo_lane(self, &ballots, hi_zero_arm) == Some((b_id, 1))
                                    || self.int_k(hi_zero_arm) == Some((32, 0xFFFF_FFFF));
                                let nz_ok = match hi_nz_arm {
                                    V::Inst(ai) => match self.insts[ai as usize].op {
                                        Op::Bin(Bin::Add, au, av) => {
                                            (firstbit_lo_lane(self, &ballots, au) == Some((b_id, 1))
                                                && self.int_k(av) == Some((32, 32)))
                                                || (firstbit_lo_lane(self, &ballots, av) == Some((b_id, 1))
                                                    && self.int_k(au) == Some((32, 32)))
                                        }
                                        _ => false,
                                    },
                                    _ => false,
                                };
                                if zero_ok && nz_ok { Some(b_id) } else { None }
                            } else {
                                None
                            }
                        } else {
                            None
                        };
                        if let Some(b_id) = matched_ballot
                            && self.int_k(ballots[&b_id]) == Some((1, 1))
                        {
                            rlf_actions.push((id, x));
                        }
                    }
                    _ => {}
                }
            }

            if any_actions.is_empty() && rlf_actions.is_empty() {
                continue;
            }
            changed = true;
            let mut insert_before: HashMap<u32, u32> = HashMap::new();
            if !any_actions.is_empty() {
                let i32_ty = self.int(32);
                let i1_ty = self.int(1);
                let fn_ty = self.func_ty(i1_ty, vec![i32_ty, i1_ty]);
                let V::Func(fn_id) = self.function("dx.op.waveAnyTrue", fn_ty, Some(Attr::NoUnwind), false) else {
                    unreachable!()
                };
                let op113 = self.i32(113);
                let ktrue = self.bool(true);
                for (cmp_id, cond, invert) in any_actions {
                    if !invert {
                        self.insts[cmp_id as usize].op = Op::Call(fn_id, vec![op113, cond]);
                    } else {
                        let call_id = self.insts.len() as u32;
                        self.insts.push(Inst {
                            ty: i1_ty,
                            op: Op::Call(fn_id, vec![op113, cond]),
                            flags: 0,
                            precise: false,
                        });
                        insert_before.insert(cmp_id, call_id);
                        self.insts[cmp_id as usize].op = Op::Bin(Bin::Xor, V::Inst(call_id), ktrue);
                    }
                }
            }
            if !rlf_actions.is_empty() {
                let i32_ty = self.int(32);
                let fn_ty = self.func_ty(i32_ty, vec![i32_ty, i32_ty]);
                let V::Func(fn_id) =
                    self.function("dx.op.waveReadLaneFirst.i32", fn_ty, Some(Attr::NoUnwind), false)
                else {
                    unreachable!()
                };
                let op118 = self.i32(118);
                for (call_id, x) in rlf_actions {
                    self.insts[call_id as usize].op = Op::Call(fn_id, vec![op118, x]);
                }
            }
            if !insert_before.is_empty() {
                let old = std::mem::take(&mut self.blocks[bi].body);
                let mut new_body = Vec::with_capacity(old.len() + insert_before.len());
                for id in old {
                    if let Some(pre) = insert_before.remove(&id) {
                        new_body.push(pre);
                    }
                    new_body.push(id);
                }
                self.blocks[bi].body = new_body;
            }
        }
        changed
    }

    /// Exact consumer-driven elimination of legacy products (`select(a == 0 || b == 0, 0.0, a * b)`):
    /// when every consumer of a legacy product is `Saturate(s)`, `FMax(k, s)` with finite `k >= +0.0`,
    /// or `FMin(k, s)` with finite `k < 0.0`, the `0 * ±inf/NaN -> NaN` edge case produces the exact
    /// same result as `0.0` (`Saturate(NaN) == +0.0`, `FMax(+0.0, NaN) == +0.0`, `FMin(k < 0, NaN) == k`),
    /// so the legacy select collapses directly to `a * b`.
    pub(super) fn prune_consumer_guarded_legacy_muls(&mut self) -> bool {
        if self.legacy.is_empty() || self.blocks.is_empty() {
            return false;
        }
        let tree = self.dominator_tree();
        let n = self.insts.len();
        // `users[id]`: list of `(is_term, inst_id)` uses.
        let mut users: Vec<Vec<Option<u32>>> = vec![Vec::new(); n];
        for &b in &tree.order {
            let blk = &self.blocks[b];
            for &id in blk.phis.iter().chain(&blk.body) {
                for_each_operand(&self.insts[id as usize].op, |v| {
                    if let V::Inst(u) = v {
                        users[u as usize].push(Some(id));
                    }
                });
            }
            if let Some(Term::CondBr(V::Inst(u), _, _)) = blk.term {
                users[u as usize].push(None);
            }
        }

        let absorbs_nan_like_zero = |s: &Self, user_id: u32, target: V| -> bool {
            let Op::Call(f, ref args) = s.insts[user_id as usize].op else {
                return false;
            };
            let fname = s.funcs[f as usize].name.as_str();
            let Some((_, code)) = args.first().and_then(|a| s.int_k(*a)) else {
                return false;
            };
            match (fname, code, &args[1..]) {
                ("dx.op.unary.f32", 7, [x]) => *x == target,
                ("dx.op.binary.f32", 35, [a, b]) => {
                    let other = if *a == target && *b != target {
                        Some(*b)
                    } else if *b == target && *a != target {
                        Some(*a)
                    } else {
                        None
                    };
                    // Require finite `k > 0.0` or exact `+0.0` (`0x0000_0000`), not `-0.0`.
                    other
                        .and_then(|o| s.float_k(o))
                        .is_some_and(|k| k.is_finite() && (k > 0.0 || k.to_bits() == 0))
                }
                ("dx.op.binary.f32", 36, [a, b]) => {
                    let other = if *a == target && *b != target {
                        Some(*b)
                    } else if *b == target && *a != target {
                        Some(*a)
                    } else {
                        None
                    };
                    other
                        .and_then(|o| s.float_k(o))
                        .is_some_and(|k| k.is_finite() && k < 0.0)
                }
                _ => false,
            }
        };

        let mut repl: Vec<Option<V>> = vec![None; n];
        let mut to_drop = Vec::new();
        let mut muls_to_flag = Vec::new();
        for &s_i in &self.legacy {
            let Op::Select(_, zero, mul_v) = self.insts[s_i as usize].op else {
                continue;
            };
            if self.float_k(zero) != Some(0.0) {
                continue;
            }
            let V::Inst(mi) = mul_v else {
                continue;
            };
            if !matches!(self.insts[mi as usize].op, Op::Bin(Bin::Mul, _, _)) {
                continue;
            }
            let us = &users[s_i as usize];
            if us.is_empty() {
                continue;
            }
            let sv = V::Inst(s_i);
            if us.iter().all(|u| u.is_some_and(|uid| absorbs_nan_like_zero(self, uid, sv))) {
                repl[s_i as usize] = Some(mul_v);
                to_drop.push(s_i);
                muls_to_flag.push(mi);
            }
        }
        if to_drop.is_empty() {
            return false;
        }
        let fm = self.fast_math;
        for s_i in to_drop {
            self.legacy.remove(&s_i);
            LEGACY_DROPPED.set(LEGACY_DROPPED.get() + 1);
        }
        if fm != 0 {
            for mi in muls_to_flag {
                if !self.insts[mi as usize].precise {
                    self.set_flags(V::Inst(mi), fm);
                }
            }
        }
        for &b in &tree.order {
            let blk = &mut self.blocks[b];
            for &id in blk.phis.iter().chain(&blk.body) {
                map_operands(&mut self.insts[id as usize].op, |v| resolve(&repl, v));
            }
            if let Some(Term::CondBr(c, t, f)) = blk.term {
                blk.term = Some(Term::CondBr(resolve(&repl, c), t, f));
            }
        }
        true
    }

    /// Hoists the unique `dx.op.setMeshOutputCounts(nv, np)` (along with any
    /// pure arithmetic computing `nv`/`np`) to the earliest non-loop dominating
    /// block that `s_blk` post-dominates, with no intervening mesh outputs or
    /// barriers. Issuing `MSG_GS_ALLOC_REQ` before vertex transform lets the
    /// hardware allocate mesh export space early instead of stalling after
    /// vertex math.
    pub(super) fn hoist_set_mesh_output_counts(&mut self) -> bool {
        let n = self.blocks.len();
        if n <= 1 {
            return false;
        }
        let tree = self.dominator_tree();
        let (tin, tout, _post, loop_depth) = self.dfs_and_loop_depths(&tree);
        let dominates = |a: usize, b: usize| tin[a] != 0 && tin[a] <= tin[b] && tout[b] <= tout[a];

        let mut set_counts: Option<(usize, u32, V, V)> = None;
        for &b in &tree.order {
            for &id in &self.blocks[b].body {
                if let Op::Call(f, ref args) = self.insts[id as usize].op
                    && self.funcs[f as usize].name == "dx.op.setMeshOutputCounts"
                    && args.len() == 3
                    && self.int_k(args[0]) == Some((32, 168))
                {
                    if set_counts.is_some() {
                        return false;
                    }
                    set_counts = Some((b, id, args[1], args[2]));
                }
            }
        }
        let Some((s_blk, smoc_id, nv, np)) = set_counts else {
            return false;
        };
        if loop_depth[s_blk] != 0 || s_blk == 0 {
            return false;
        }

        // Compute post-dominators on the reachable CFG so we only hoist to a
        // block `t` that is guaranteed to reach `s_blk` on every path.
        let exit = n;
        let mut rev_succ: Vec<Vec<usize>> = vec![Vec::new(); n + 1];
        let mut rev_pred: Vec<Vec<usize>> = vec![Vec::new(); n + 1];
        for &b in &tree.order {
            let succs = successors(self.blocks[b].term);
            if succs.is_empty() {
                rev_succ[exit].push(b);
                rev_pred[b].push(exit);
            } else {
                for &s in succs.iter() {
                    if tin[s] != 0 {
                        rev_succ[s].push(b);
                        rev_pred[b].push(s);
                    }
                }
            }
        }
        let mut r_seen = vec![false; n + 1];
        let mut r_post = Vec::with_capacity(n + 1);
        let mut r_stk = vec![(exit, 0usize)];
        r_seen[exit] = true;
        while let Some((u, idx)) = r_stk.last_mut() {
            let u = *u;
            if *idx < rev_succ[u].len() {
                let next = rev_succ[u][*idx];
                *idx += 1;
                if !r_seen[next] {
                    r_seen[next] = true;
                    r_stk.push((next, 0));
                }
            } else {
                r_post.push(u);
                r_stk.pop();
            }
        }
        if !r_seen[s_blk] {
            return false;
        }
        r_post.reverse();
        let mut r_pos = vec![usize::MAX; n + 1];
        for (i, &u) in r_post.iter().enumerate() {
            r_pos[u] = i;
        }
        let mut ipdom = vec![usize::MAX; n + 1];
        ipdom[exit] = exit;
        let intersect_pdom = |mut a: usize, mut b: usize, ipdom: &[usize]| -> usize {
            while a != b {
                while r_pos[a] > r_pos[b] {
                    a = ipdom[a];
                }
                while r_pos[b] > r_pos[a] {
                    b = ipdom[b];
                }
            }
            a
        };
        let mut pdom_changed = true;
        while pdom_changed {
            pdom_changed = false;
            for &u in r_post.iter().skip(1) {
                let mut new_id = usize::MAX;
                for &p in &rev_pred[u] {
                    if ipdom[p] != usize::MAX {
                        new_id = if new_id == usize::MAX {
                            p
                        } else {
                            intersect_pdom(p, new_id, &ipdom)
                        };
                    }
                }
                if new_id != usize::MAX && ipdom[u] != new_id {
                    ipdom[u] = new_id;
                    pdom_changed = true;
                }
            }
        }
        let post_dominates = |a: usize, mut b: usize| -> bool {
            let mut steps = 0usize;
            while b != exit && steps <= n {
                if b == a {
                    return true;
                }
                let next = ipdom[b];
                if next == usize::MAX || next == b {
                    break;
                }
                b = next;
                steps += 1;
            }
            false
        };

        let mut def_blk = vec![usize::MAX; self.insts.len()];
        let mut is_phi = vec![false; self.insts.len()];
        for &b in &tree.order {
            for &id in &self.blocks[b].phis {
                def_blk[id as usize] = b;
                is_phi[id as usize] = true;
            }
            for &id in &self.blocks[b].body {
                def_blk[id as usize] = b;
            }
        }
        let is_pure_hoistable = |id: u32| -> bool {
            if is_phi[id as usize] {
                return false;
            }
            match &self.insts[id as usize].op {
                Op::Bin(..) | Op::Cast(..) | Op::Cmp(..) | Op::Select(..) | Op::Extract(..) => true,
                Op::Call(f, _) => self.funcs[*f as usize].attr == Some(Attr::ReadNone),
                _ => false,
            }
        };
        let has_blocking_effect = |b: usize, stop_at: Option<u32>| -> bool {
            for &id in &self.blocks[b].body {
                if stop_at == Some(id) {
                    break;
                }
                if let Op::Call(f, _) = self.insts[id as usize].op {
                    let nm = self.funcs[f as usize].name.as_str();
                    if matches!(
                        nm,
                        "dx.op.barrier"
                            | "dx.op.emitIndices"
                            | "dx.op.storeVertexOutput.f32"
                            | "dx.op.storeVertexOutput.i32"
                            | "dx.op.storeVertexOutput.f16"
                            | "dx.op.storeVertexOutput.i16"
                            | "dx.op.storePrimitiveOutput.f32"
                            | "dx.op.storePrimitiveOutput.i32"
                            | "dx.op.storePrimitiveOutput.f16"
                            | "dx.op.storePrimitiveOutput.i16"
                            | "dx.op.setMeshOutputCounts"
                    ) {
                        return true;
                    }
                }
            }
            false
        };

        // Walk up idom chain from `s_blk` and pick the earliest valid hoist target.
        let mut ancestors = Vec::new();
        let mut cur = tree.idom[s_blk];
        while cur != usize::MAX {
            ancestors.push(cur);
            if cur == 0 {
                break;
            }
            let next = tree.idom[cur];
            if next == cur {
                break;
            }
            cur = next;
        }
        // Check earliest ancestor first (`ancestors.iter().rev()`).
        let mut best: Option<(usize, Vec<u32>)> = None;
        for &cand in ancestors.iter().rev() {
            if loop_depth[cand] != 0 || !post_dominates(s_blk, cand) {
                continue;
            }
            // Check no blocking mesh/barrier ops on any path from `cand` to `s_blk`.
            let mut blocked = has_blocking_effect(s_blk, Some(smoc_id));
            if !blocked {
                let mut seen = vec![false; n];
                let mut q = Vec::new();
                for &succ in successors(self.blocks[cand].term).iter() {
                    if succ != s_blk && tin[succ] != 0 && !seen[succ] {
                        seen[succ] = true;
                        q.push(succ);
                    }
                }
                while let Some(u) = q.pop() {
                    if has_blocking_effect(u, None) {
                        blocked = true;
                        break;
                    }
                    for &succ in successors(self.blocks[u].term).iter() {
                        if succ != s_blk && tin[succ] != 0 && !seen[succ] {
                            seen[succ] = true;
                            q.push(succ);
                        }
                    }
                }
            }
            if blocked {
                continue;
            }
            // Collect transitive pure deps of `nv` and `np` defined strictly after `cand`.
            let mut to_move_set = vec![false; self.insts.len()];
            let mut stk = vec![nv, np];
            let mut ok = true;
            while let Some(v) = stk.pop() {
                let V::Inst(id) = v else { continue };
                let db = def_blk[id as usize];
                if db == usize::MAX {
                    ok = false;
                    break;
                }
                if dominates(db, cand) {
                    continue;
                }
                if !dominates(db, s_blk) || !is_pure_hoistable(id) {
                    ok = false;
                    break;
                }
                if !to_move_set[id as usize] {
                    to_move_set[id as usize] = true;
                    for_each_operand(&self.insts[id as usize].op, |opv| stk.push(opv));
                }
            }
            if !ok {
                continue;
            }
            // Order `to_move` in dominator-tree + block-body order (valid topological order).
            let mut ordered = Vec::new();
            for &b in &tree.order {
                for &id in &self.blocks[b].body {
                    if to_move_set[id as usize] {
                        ordered.push(id);
                    }
                }
            }
            best = Some((cand, ordered));
            break;
        }
        let Some((target, moved_deps)) = best else {
            return false;
        };
        let mut removed = vec![false; self.insts.len()];
        for &id in &moved_deps {
            removed[id as usize] = true;
        }
        removed[smoc_id as usize] = true;
        for &b in &tree.order {
            if b != target {
                self.blocks[b].body.retain(|&id| !removed[id as usize]);
            }
        }
        self.blocks[target].body.extend(moved_deps);
        self.blocks[target].body.push(smoc_id);
        true
    }

    /// Hoists a guarded `dx.op.storeVertexOutput.*` block across `EmitIndices`
    /// back into the tail of the dominating vertex-computation block when both
    /// branches test the same (or negated) vertex-active condition and
    /// `SetMeshOutputCounts` already dominates the vertex tail.
    ///
    /// In Xbox mesh shaders, vertex attributes are computed inside `if (tid < nv)`,
    /// carried across `if (tid < np) EmitIndices(...)` via 22-38 PHIs, and then
    /// unpacked and exported in a second `if (tid < nv) StoreVertexOutput(...)`.
    /// Because `StoreVertexOutput` and `EmitIndices` write disjoint mesh output
    /// arrays with no ordering dependency after `SetMeshOutputCounts`, hoisting
    /// `StoreVertexOutput` + its local pure unpack ops into `V_end` eliminates
    /// 22-38 live VGPR PHIs, drops the redundant branch, and exposes f16
    /// pack/unpack peepholes directly in `V_end`.
    pub(super) fn hoist_mesh_vertex_stores(&mut self) -> bool {
        if self.blocks.len() <= 2
            || !self.funcs.iter().any(|f| f.name == "dx.op.setMeshOutputCounts")
        {
            return false;
        }
        let n = self.blocks.len();
        let tree = self.dominator_tree();
        let (tin, tout, _post, loop_depth) = self.dfs_and_loop_depths(&tree);
        let dominates = |a: usize, b: usize| tin[a] != 0 && tin[a] <= tin[b] && tout[b] <= tout[a];

        let mut smoc_blk: Option<usize> = None;
        for &b in &tree.order {
            for &id in &self.blocks[b].body {
                if let Op::Call(f, ref args) = self.insts[id as usize].op
                    && self.funcs.get(f as usize).is_some_and(|ff| ff.name == "dx.op.setMeshOutputCounts")
                    && args.len() == 3
                    && self.int_k(args[0]) == Some((32, 168))
                {
                    if smoc_blk.is_some() {
                        return false;
                    }
                    smoc_blk = Some(b);
                }
            }
        }
        let Some(smoc_blk) = smoc_blk else {
            return false;
        };

        let mut def_blk = vec![usize::MAX; self.insts.len()];
        let mut used_blk: Vec<Option<usize>> = vec![None; self.insts.len()];
        let mark_use = |used: &mut [Option<usize>], v: V, b: usize| {
            if let V::Inst(u) = v {
                let slot = &mut used[u as usize];
                *slot = match *slot {
                    None => Some(b),
                    Some(prev) if prev == b => Some(b),
                    Some(_) => Some(usize::MAX),
                };
            }
        };
        for &b in &tree.order {
            for &id in &self.blocks[b].phis {
                def_blk[id as usize] = b;
                for_each_operand(&self.insts[id as usize].op, |v| mark_use(&mut used_blk, v, b));
            }
            for &id in &self.blocks[b].body {
                def_blk[id as usize] = b;
                for_each_operand(&self.insts[id as usize].op, |v| mark_use(&mut used_blk, v, b));
            }
            if let Some(Term::CondBr(c, _, _)) = self.blocks[b].term {
                mark_use(&mut used_blk, c, b);
            }
        }

        let is_store_vertex = |id: u32| -> bool {
            if let Op::Call(f, ref args) = self.insts[id as usize].op {
                self.funcs
                    .get(f as usize)
                    .is_some_and(|ff| ff.name.starts_with("dx.op.storeVertexOutput."))
                    && args.first().and_then(|&a| self.int_k(a)) == Some((32, 171))
            } else {
                false
            }
        };
        let is_pure_unpack = |id: u32| -> bool {
            match &self.insts[id as usize].op {
                Op::Bin(..)
                | Op::Cast(..)
                | Op::Cmp(..)
                | Op::Select(..)
                | Op::Extract(..) => true,
                Op::Call(f, _) => {
                    self.funcs.get(*f as usize).and_then(|ff| ff.attr) == Some(Attr::ReadNone)
                }
                _ => false,
            }
        };
        let has_blocking = |b: usize| -> bool {
            for &id in &self.blocks[b].body {
                if let Op::Call(f, _) = self.insts[id as usize].op
                    && let Some(ff) = self.funcs.get(f as usize)
                {
                    let nm = ff.name.as_str();
                    if nm == "dx.op.barrier"
                        || nm.starts_with("dx.op.barrierBy")
                        || nm == "dx.op.setMeshOutputCounts"
                        || nm.starts_with("dx.op.storeVertexOutput.")
                    {
                        return true;
                    }
                }
            }
            false
        };
        let match_cond = |c2: V, c1: V| -> Option<bool> {
            if c2 == c1 {
                return Some(true);
            }
            let is_not = |x: V, y: V| -> bool {
                if let V::Inst(i) = x
                    && let Op::Bin(Bin::Xor, a, b) = self.insts[i as usize].op
                {
                    (a == y && self.int_k(b) == Some((1, 1)))
                        || (b == y && self.int_k(a) == Some((1, 1)))
                } else {
                    false
                }
            };
            if is_not(c2, c1) || is_not(c1, c2) {
                return Some(false);
            }
            None
        };

        let mut moves: Vec<(usize, usize, HashMap<u32, V>)> = Vec::new();
        let mut claimed_ecand: HashSet<usize> = HashSet::new();
        let mut claimed_vend: HashSet<usize> = HashSet::new();

        for &e_branch in &tree.order {
            if loop_depth[e_branch] != 0 {
                continue;
            }
            let Some(Term::CondBr(cond2, t2, f2)) = self.blocks[e_branch].term else {
                continue;
            };
            if t2 == f2 {
                continue;
            }
            for &(e_cand, took_true) in &[(t2, true), (f2, false)] {
                if claimed_ecand.contains(&e_cand)
                    || tin[e_cand] == 0
                    || loop_depth[e_cand] != 0
                    || tree.preds[e_cand].len() != 1
                    || !self.blocks[e_cand].phis.is_empty()
                    || !matches!(self.blocks[e_cand].term, Some(Term::Br(_)))
                {
                    continue;
                }
                let mut has_store = false;
                let mut body_ok = true;
                for &id in &self.blocks[e_cand].body {
                    if is_store_vertex(id) {
                        has_store = true;
                    } else if is_pure_unpack(id)
                        && used_blk[id as usize].is_none_or(|u| u == e_cand)
                    {
                        // Local pure unpack op only used inside `e_cand`.
                    } else {
                        body_ok = false;
                        break;
                    }
                }
                if !has_store || !body_ok {
                    continue;
                }

                // Walk up `idom` from `e_branch` to find the vertex-diamond join `j`.
                let mut cur = tree.idom[e_branch];
                let mut steps = 0usize;
                let mut found: Option<(usize, HashMap<u32, V>)> = None;
                while cur != usize::MAX && steps < 64 {
                    steps += 1;
                    let j = cur;
                    let next = tree.idom[j];
                    if loop_depth[j] == 0
                        && tree.preds[j].len() == 2
                        && !self.blocks[j].phis.is_empty()
                        && next != usize::MAX
                        && next != j
                        && loop_depth[next] == 0
                        && let Some(Term::CondBr(cond1, t1, f1)) = self.blocks[next].term
                        && t1 != f1
                        && let Some(same_pol) = match_cond(cond2, cond1)
                    {
                        let (v_entry, v_skip) = if took_true == same_pol {
                            (t1, f1)
                        } else {
                            (f1, t1)
                        };
                        let v_skip_pred = if v_skip == j {
                            Some(next)
                        } else if tin[v_skip] != 0
                            && tree.preds[v_skip].len() == 1
                            && self.blocks[v_skip].phis.is_empty()
                            && self.blocks[v_skip].body.is_empty()
                            && matches!(self.blocks[v_skip].term, Some(Term::Br(t)) if t == j)
                        {
                            Some(v_skip)
                        } else {
                            None
                        };
                        if let Some(skip_p) = v_skip_pred
                            && tin[v_entry] != 0
                            && tree.preds[v_entry].len() == 1
                        {
                            let p0 = tree.preds[j][0];
                            let p1 = tree.preds[j][1];
                            let v_end = if p0 == skip_p {
                                Some(p1)
                            } else if p1 == skip_p {
                                Some(p0)
                            } else {
                                None
                            };
                            if let Some(v_end) = v_end
                                && v_end != skip_p
                                && !claimed_vend.contains(&v_end)
                                && loop_depth[v_end] == 0
                                && dominates(v_entry, v_end)
                                && dominates(smoc_blk, v_end)
                                && matches!(self.blocks[v_end].term, Some(Term::Br(t)) if t == j)
                            {
                                // Verify every path from `j` reaches `e_branch` via a
                                // barrier/store-free finite DAG with no early exits.
                                let mut color = vec![0u8; n];
                                let mut region_ok = !has_blocking(e_branch);
                                if region_ok {
                                    let mut dfs: Vec<(usize, usize)> = vec![(j, 0)];
                                    color[j] = 1;
                                    while let Some((u, si)) = dfs.last_mut() {
                                        let u = *u;
                                        if u == e_branch {
                                            color[u] = 2;
                                            dfs.pop();
                                            continue;
                                        }
                                        if *si == 0 {
                                            if !dominates(j, u)
                                                || u == e_cand
                                                || has_blocking(u)
                                            {
                                                region_ok = false;
                                                break;
                                            }
                                            if successors(self.blocks[u].term).is_empty() {
                                                region_ok = false;
                                                break;
                                            }
                                        }
                                        let succs = successors(self.blocks[u].term);
                                        if *si < succs.len() {
                                            let s = succs[*si];
                                            *si += 1;
                                            if s >= n || color[s] == 1 {
                                                region_ok = false;
                                                break;
                                            }
                                            if color[s] == 0 {
                                                color[s] = 1;
                                                dfs.push((s, 0));
                                            }
                                        } else {
                                            color[u] = 2;
                                            dfs.pop();
                                        }
                                    }
                                    if color[e_branch] != 2 || color[e_cand] != 0 {
                                        region_ok = false;
                                    }
                                }
                                if region_ok {
                                    let mut phi_remap: HashMap<u32, V> = HashMap::new();
                                    let mut phis_ok = true;
                                    for &pid in &self.blocks[j].phis {
                                        if let Op::Phi(ref inc) = self.insts[pid as usize].op
                                            && let Some(&(v, _)) = inc.iter().find(|&&(_, p)| p == v_end)
                                        {
                                            phi_remap.insert(pid, v);
                                        } else {
                                            phis_ok = false;
                                            break;
                                        }
                                    }
                                    if phis_ok {
                                        let mut in_ecand: HashSet<u32> = HashSet::new();
                                        let mut ops_ok = true;
                                        for &id in &self.blocks[e_cand].body {
                                            for_each_operand(&self.insts[id as usize].op, |v| {
                                                if !ops_ok {
                                                    return;
                                                }
                                                let V::Inst(u) = v else { return };
                                                if in_ecand.contains(&u) {
                                                    return;
                                                }
                                                let resolved = phi_remap.get(&u).copied().unwrap_or(v);
                                                if let V::Inst(r) = resolved {
                                                    let db = def_blk[r as usize];
                                                    if db == usize::MAX || !dominates(db, v_end) {
                                                        ops_ok = false;
                                                    }
                                                }
                                            });
                                            if !ops_ok {
                                                break;
                                            }
                                            in_ecand.insert(id);
                                        }
                                        if ops_ok {
                                            found = Some((v_end, phi_remap));
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                    }
                    if next == j {
                        break;
                    }
                    cur = next;
                }

                if let Some((v_end, phi_remap)) = found {
                    claimed_ecand.insert(e_cand);
                    claimed_vend.insert(v_end);
                    moves.push((e_cand, v_end, phi_remap));
                }
            }
        }

        if moves.is_empty() {
            return false;
        }
        for (e_cand, v_end, phi_remap) in moves {
            let moved = std::mem::take(&mut self.blocks[e_cand].body);
            for &id in &moved {
                map_operands(&mut self.insts[id as usize].op, |v| match v {
                    V::Inst(u) => phi_remap.get(&u).copied().unwrap_or(v),
                    _ => v,
                });
            }
            self.blocks[v_end].body.extend(moved);
        }
        true
    }

    /// Promotes loop-nested indexed select chains (`v_movrels_b32` lowerings:
    /// `sel_k = select(idx == k, val_k, sel_{k-1})` for contiguous `k = 0..N`,
    /// `N >= 12`) to a read-only-in-loop `private_global [N x i32]` array
    /// populated once in the loop preheader, overlaying any `<= 4` loop-varying
    /// or differing slots with post-load `select`s. Sibling chains in the same
    /// block sharing a shifted slice of the largest array reuse the same global
    /// so `amdxc64` emits 1-cycle native `s_movrels_b32`/`v_movrels_b32` with
    /// zero scratch memory.
    pub(super) fn promote_indexed_select_chains(&mut self) -> bool {
        let n_blk = self.blocks.len();
        if n_blk == 0 {
            return false;
        }
        let tree = self.dominator_tree();
        let (tin, tout, _post, loop_depth) = self.dfs_and_loop_depths(&tree);
        let dominates = |a: usize, b: usize| tin[a] != 0 && tin[a] <= tin[b] && tout[b] <= tout[a];

        // Map each block inside a natural loop to the innermost loop's unique
        // `(preheader, header, depth)` and record each header's full loop body.
        let mut loop_preheader: Vec<Option<(usize, usize, u32)>> = vec![None; n_blk];
        let mut hdr_in_loop: HashMap<usize, Vec<bool>> = HashMap::new();
        for &latch in &tree.order {
            for &hdr in successors(self.blocks[latch].term).iter() {
                if !dominates(hdr, latch) {
                    continue;
                }
                let mut outside: Option<usize> = None;
                let mut multi = false;
                for &p in &tree.preds[hdr] {
                    if dominates(hdr, p) {
                        continue;
                    }
                    match outside {
                        None => outside = Some(p),
                        Some(prev) if prev == p => {}
                        Some(_) => {
                            multi = true;
                            break;
                        }
                    }
                }
                let Some(pre) = outside.filter(|&p| !multi && dominates(p, hdr)) else {
                    continue;
                };
                let mut in_loop = vec![false; n_blk];
                in_loop[hdr] = true;
                let mut w = Vec::new();
                if latch != hdr {
                    in_loop[latch] = true;
                    w.push(latch);
                }
                while let Some(cur) = w.pop() {
                    for &p in &tree.preds[cur] {
                        if !in_loop[p] && dominates(hdr, p) {
                            in_loop[p] = true;
                            w.push(p);
                        }
                    }
                }
                let depth = loop_depth[hdr];
                let body_entry = hdr_in_loop.entry(hdr).or_insert_with(|| vec![false; n_blk]);
                for (bi, &inside) in in_loop.iter().enumerate() {
                    if inside {
                        body_entry[bi] = true;
                        if loop_preheader[bi].is_none_or(|(_, _, d)| depth > d) {
                            loop_preheader[bi] = Some((pre, hdr, depth));
                        }
                    }
                }
            }
        }

        let n_inst = self.insts.len();
        let mut def_blk = vec![usize::MAX; n_inst];
        let mut use_count = vec![0u32; n_inst];
        for &b in &tree.order {
            let blk = &self.blocks[b];
            for &id in blk.phis.iter().chain(&blk.body) {
                def_blk[id as usize] = b;
                for_each_operand(&self.insts[id as usize].op, |v| {
                    if let V::Inst(u) = v {
                        use_count[u as usize] = use_count[u as usize].saturating_add(1);
                    }
                });
            }
            if let Some(Term::CondBr(V::Inst(u), _, _)) = blk.term {
                use_count[u as usize] = use_count[u as usize].saturating_add(1);
            }
        }

        let is_in_pre = |v: V, pre: usize| -> bool {
            match v {
                V::Inst(id) => {
                    let db = def_blk[id as usize];
                    db != usize::MAX && dominates(db, pre)
                }
                _ => true,
            }
        };

        let match_eq_k = |s: &Self, cond: V| -> Option<(V, u32)> {
            let V::Inst(ci) = cond else { return None };
            let Op::Cmp(pred::EQ, a, b) = s.insts[ci as usize].op else {
                return None;
            };
            if let Some((32, k)) = s.int_k(b)
                && k <= 255
            {
                return Some((a, k as u32));
            }
            if let Some((32, k)) = s.int_k(a)
                && k <= 255
            {
                return Some((b, k as u32));
            }
            None
        };

        struct Chain {
            blk: usize,
            pre: usize,
            hdr: usize,
            idx: V,
            tail_id: u32,
            default_val: V,
            elems: Vec<V>,
        }

        let mut all_chains: Vec<Chain> = Vec::new();
        for &b in &tree.order {
            let Some((pre, hdr, _)) = loop_preheader[b] else {
                continue;
            };
            // Find all `select(idx == k, val_k, prev)` links in block `b`.
            let mut link_info: HashMap<u32, (V, u32, V, V)> = HashMap::new();
            let mut has_succ: HashSet<u32> = HashSet::new();
            for &id in &self.blocks[b].body {
                if self.int_bits(self.insts[id as usize].ty) != Some(32) {
                    continue;
                }
                let Op::Select(cond, val_k, prev) = self.insts[id as usize].op else {
                    continue;
                };
                let Some((idx, k)) = match_eq_k(self, cond) else {
                    continue;
                };
                link_info.insert(id, (idx, k, val_k, prev));
                if let V::Inst(pi) = prev
                    && link_info.get(&pi).is_some_and(|&(pidx, pk, _, _)| pidx == idx && pk + 1 == k)
                {
                    has_succ.insert(pi);
                }
            }
            for &id in &self.blocks[b].body {
                let Some(&(idx, tail_k, _, _)) = link_info.get(&id) else {
                    continue;
                };
                if has_succ.contains(&id) || !(11..=63).contains(&tail_k) {
                    continue;
                }
                // Walk backward checking contiguous `k, k-1, ..., 0` and single-use intermediates.
                let expected_len = (tail_k + 1) as usize;
                let mut rev_elems = Vec::with_capacity(expected_len);
                let mut cur_id = id;
                let mut want_k = tail_k;
                let mut ok = true;
                let default_val;
                loop {
                    let Some(&(lidx, lk, val_k, prev)) = link_info.get(&cur_id) else {
                        ok = false;
                        default_val = V::Const(0);
                        break;
                    };
                    if lidx != idx || lk != want_k || (cur_id != id && use_count[cur_id as usize] != 1) {
                        ok = false;
                        default_val = V::Const(0);
                        break;
                    }
                    rev_elems.push(val_k);
                    if want_k == 0 {
                        default_val = prev;
                        break;
                    }
                    want_k -= 1;
                    let V::Inst(pi) = prev else {
                        ok = false;
                        default_val = V::Const(0);
                        break;
                    };
                    cur_id = pi;
                }
                if !ok || rev_elems.len() != expected_len {
                    continue;
                }
                rev_elems.reverse();
                let varying = rev_elems.iter().filter(|&&v| !is_in_pre(v, pre)).count();
                if varying > 4 || rev_elems.len().saturating_sub(varying) < 10 {
                    continue;
                }
                all_chains.push(Chain {
                    blk: b,
                    pre,
                    hdr,
                    idx,
                    tail_id: id,
                    default_val,
                    elems: rev_elems,
                });
            }
        }
        if all_chains.is_empty() {
            return false;
        }

        // First cluster chains within each `(blk, pre, hdr, idx)` group into
        // intra-loop base slices (`<= 4` overlay diffs), then share a single
        // `private_global` across non-nested sibling loops whose base slices
        // overlap by >= 50% (storing shared slots once in their LCA dominator
        // and only per-loop differing slots in each loop's preheader). Keep
        // total module `private_global` slots `<= 64` so VGPR pressure stays low.
        let i32_ty = self.int(32);
        let i1_ty = self.int(1);
        let zero_i32 = self.i32(0);

        struct GroupSlice {
            pre: usize,
            hdr: usize,
            stored: Vec<V>,
            /// `(chain_idx, offset_in_stored, overlays)`
            uses: Vec<(usize, usize, Vec<(u32, V)>)>,
        }

        let mut group_order: Vec<(usize, usize, usize, V)> = Vec::new();
        let mut groups: HashMap<(usize, usize, usize, V), Vec<usize>> = HashMap::new();
        for (ci, ch) in all_chains.iter().enumerate() {
            let key = (ch.blk, ch.pre, ch.hdr, ch.idx);
            groups
                .entry(key)
                .or_insert_with(|| {
                    group_order.push(key);
                    Vec::new()
                })
                .push(ci);
        }

        let mut slices: Vec<GroupSlice> = Vec::new();
        for key in group_order {
            let mut members = groups.remove(&key).unwrap_or_default();
            members.sort_by(|&a, &b| {
                all_chains[b]
                    .elems
                    .len()
                    .cmp(&all_chains[a].elems.len())
                    .then_with(|| all_chains[a].tail_id.cmp(&all_chains[b].tail_id))
            });
            let slice_start = slices.len();
            for ci in members {
                let ch = &all_chains[ci];
                let lb = ch.elems.len();
                let mut best: Option<(usize, usize, Vec<(u32, V)>)> = None;
                for (si, s) in slices.iter().enumerate().skip(slice_start) {
                    let la = s.stored.len();
                    if lb > la {
                        continue;
                    }
                    for off in 0..=(la - lb) {
                        let mut diffs = Vec::new();
                        for k in 0..lb {
                            if ch.elems[k] != s.stored[off + k] {
                                diffs.push((k as u32, ch.elems[k]));
                                if diffs.len() > 4 {
                                    break;
                                }
                            }
                        }
                        if diffs.len() <= 4
                            && best
                                .as_ref()
                                .is_none_or(|(_, _, prev)| diffs.len() < prev.len())
                        {
                            best = Some((si, off, diffs));
                        }
                    }
                }
                if let Some((si, off, diffs)) = best {
                    slices[si].uses.push((ci, off, diffs));
                } else {
                    let mut stored = Vec::with_capacity(lb);
                    let mut overlays = Vec::new();
                    for (k, &v) in ch.elems.iter().enumerate() {
                        if is_in_pre(v, ch.pre) {
                            stored.push(v);
                        } else {
                            stored.push(zero_i32);
                            overlays.push((k as u32, v));
                        }
                    }
                    slices.push(GroupSlice {
                        pre: ch.pre,
                        hdr: ch.hdr,
                        stored,
                        uses: vec![(ci, 0, overlays)],
                    });
                }
            }
        }

        // Cluster `GroupSlice`s across non-nested sibling loops that share >= 50%
        // identical preheader values (e.g. `764ca63d`'s 4 frustum-cull loops).
        let mut slice_order: Vec<usize> = (0..slices.len()).collect();
        slice_order.sort_by(|&a, &b| {
            slices[b]
                .stored
                .len()
                .cmp(&slices[a].stored.len())
                .then_with(|| a.cmp(&b))
        });

        struct Cluster {
            base_len: usize,
            members: Vec<(usize, usize)>,
        }
        let mut clusters: Vec<Cluster> = Vec::new();
        let loops_disjoint = |h1: usize, h2: usize| -> bool {
            h1 != h2
                && !hdr_in_loop.get(&h1).is_some_and(|m| m[h2])
                && !hdr_in_loop.get(&h2).is_some_and(|m| m[h1])
        };
        for si in slice_order {
            let s = &slices[si];
            let lb = s.stored.len();
            let mut joined = None;
            for (cli, cl) in clusters.iter().enumerate() {
                if lb > cl.base_len {
                    continue;
                }
                if !cl
                    .members
                    .iter()
                    .all(|&(other_si, _)| loops_disjoint(slices[other_si].hdr, s.hdr))
                {
                    continue;
                }
                let ref_s = &slices[cl.members[0].0];
                let la = cl.base_len;
                let mut best_off: Option<(usize, usize)> = None;
                for off in 0..=(la - lb) {
                    let matches = (0..lb)
                        .filter(|&k| s.stored[k] == ref_s.stored[off + k])
                        .count();
                    if matches * 2 >= lb
                        && lb - matches <= 16
                        && best_off.is_none_or(|(_, bm)| matches > bm)
                    {
                        best_off = Some((off, matches));
                    }
                }
                if let Some((off, _)) = best_off {
                    joined = Some((cli, off));
                    break;
                }
            }
            if let Some((cli, off)) = joined {
                clusters[cli].members.push((si, off));
            } else {
                clusters.push(Cluster {
                    base_len: lb,
                    members: vec![(si, 0)],
                });
            }
        }

        let cluster_score = |cl: &Cluster| -> (usize, usize) {
            let chains: usize = cl.members.iter().map(|&(si, _)| slices[si].uses.len()).sum();
            let selects: usize = cl
                .members
                .iter()
                .flat_map(|&(si, _)| slices[si].uses.iter())
                .map(|&(ci, _, _)| all_chains[ci].elems.len())
                .sum();
            (chains, selects)
        };
        clusters.sort_by_key(|a| std::cmp::Reverse(cluster_score(a).1));

        let dom_lca = |mut a: usize, b: usize| -> usize {
            while !dominates(a, b) {
                let p = tree.idom[a];
                if p == usize::MAX || p == a {
                    return 0;
                }
                a = p;
            }
            a
        };

        let mut total_slots = 0usize;
        let mut accepted: Vec<Cluster> = Vec::new();
        for cl in clusters {
            let (chains, _) = cluster_score(&cl);
            if cl.base_len > 24 && chains < 2 {
                continue;
            }
            if total_slots + cl.base_len > 64 {
                continue;
            }
            total_slots += cl.base_len;
            accepted.push(cl);
        }
        if accepted.is_empty() {
            return false;
        }

        let umin_ty = self.func_ty(i32_ty, vec![i32_ty, i32_ty, i32_ty]);
        let V::Func(umin_fn) =
            self.function("dx.op.binary.i32", umin_ty, Some(Attr::ReadNone), false)
        else {
            unreachable!()
        };
        let op_umin = self.i32(40);
        let ptr_i32 = self.ptr_in(i32_ty, 0);

        let mut splice_before: HashMap<(usize, u32), Vec<u32>> = HashMap::new();

        for (next_glob_id, cl) in accepted.into_iter().enumerate() {
            let arr_ty = self.array(cl.base_len as u32, i32_ty);
            let undef_arr = self.undef(arr_ty);
            let gname = format!("__movrel_{next_glob_id}");
            let glob = self.private_global(&gname, undef_arr);

            let mut common_dom = slices[cl.members[0].0].pre;
            for &(si, _) in cl.members.iter().skip(1) {
                common_dom = dom_lca(common_dom, slices[si].pre);
            }

            let mut is_immutable = vec![false; cl.base_len];
            for (k, imm) in is_immutable.iter_mut().enumerate() {
                let mut val: Option<V> = None;
                let mut same = true;
                for &(si, off) in &cl.members {
                    let s = &slices[si];
                    if k >= off && k < off + s.stored.len() {
                        let v = s.stored[k - off];
                        match val {
                            None => val = Some(v),
                            Some(prev) if prev == v => {}
                            Some(_) => {
                                same = false;
                                break;
                            }
                        }
                    }
                }
                if same
                    && let Some(v) = val
                    && is_in_pre(v, common_dom)
                {
                    let kk = self.i32(k as u32);
                    let gep = self.element(common_dom, glob, kk);
                    self.store(common_dom, gep, v);
                    *imm = true;
                }
            }
            for &(si, off) in &cl.members {
                let s = &slices[si];
                for (j, &sv) in s.stored.iter().enumerate() {
                    let k = off + j;
                    if !is_immutable[k] {
                        let kk = self.i32(k as u32);
                        let gep = self.element(s.pre, glob, kk);
                        self.store(s.pre, gep, sv);
                    }
                }
                for &(ci, sub_off, ref overlays) in &s.uses {
                    let ch = &all_chains[ci];
                    let lb = ch.elems.len();
                    let total_off = off + sub_off;
                    let max_k = self.i32((lb - 1) as u32);
                    let koff = (total_off != 0).then(|| self.i32(total_off as u32));
                    let overlay_ks: Vec<(V, V)> = overlays
                        .iter()
                        .map(|&(k, ov)| (self.i32(k), ov))
                        .collect();
                    let klen = self.i32(lb as u32);
                    let mut emitted = Vec::new();
                    let mut push_inst = |ty: Ty, op: Op| -> V {
                        let id = self.insts.len() as u32;
                        self.insts.push(Inst {
                            ty,
                            op,
                            flags: 0,
                            precise: false,
                        });
                        emitted.push(id);
                        V::Inst(id)
                    };
                    let clamped = push_inst(i32_ty, Op::Call(umin_fn, vec![op_umin, ch.idx, max_k]));
                    let arr_idx = match koff {
                        None => clamped,
                        Some(ko) => push_inst(i32_ty, Op::Bin(Bin::Add, clamped, ko)),
                    };
                    let gep = push_inst(ptr_i32, Op::Gep(arr_ty, glob, vec![zero_i32, arr_idx]));
                    let mut val = push_inst(i32_ty, Op::Load(gep));
                    for (kk, ov) in overlay_ks {
                        let eq = push_inst(i1_ty, Op::Cmp(pred::EQ, ch.idx, kk));
                        val = push_inst(i32_ty, Op::Select(eq, ov, val));
                    }
                    let in_range = push_inst(i1_ty, Op::Cmp(pred::IULT, ch.idx, klen));
                    self.insts[ch.tail_id as usize].op = Op::Select(in_range, val, ch.default_val);
                    splice_before.insert((ch.blk, ch.tail_id), emitted);
                }
            }
        }

        // Splice all replacement sequences before their corresponding `tail_id`.
        let touched_blocks: HashSet<usize> = splice_before.keys().map(|&(b, _)| b).collect();
        for b in touched_blocks {
            let old = std::mem::take(&mut self.blocks[b].body);
            let mut new_body = Vec::with_capacity(old.len() + 32);
            for id in old {
                if let Some(pre) = splice_before.remove(&(b, id)) {
                    new_body.extend(pre);
                }
                new_body.push(id);
            }
            self.blocks[b].body = new_body;
        }
        true
    }

    /// Narrows `dx.op.barrier(80, mode)` flags using exact CFG dataflow:
    /// 1. Clears UAV fence bit `2` when no UAV write can reach a barrier since
    ///    entry or a preceding UAV-fencing barrier.
    /// 2. When `min_wave = wave_size.unwrap_or(host_wave_min) >= 16`, clears
    ///    cross-wave group-sync bit `1` (leaving LDS fence bit `8`) on
    ///    pure-LDS barriers where both all reaching LDS writes and all
    ///    subsequent LDS accesses before the next group-sync barrier are
    ///    provably restricted to Wave 0 (`flattened_tid < min_wave`).
    pub(super) fn narrow_barriers(&mut self) -> bool {
        let n = self.blocks.len();
        if n == 0 {
            return false;
        }
        let effects = self.effects();
        let barrier_mode = |m: &Self, id: u32| -> Option<u32> {
            let Op::Call(f, args) = &m.insts[id as usize].op else {
                return None;
            };
            if m.funcs[*f as usize].name != "dx.op.barrier" {
                return None;
            }
            let (_, mode) = m.int_k(*args.get(1)?)?;
            Some(mode as u32)
        };
        let mut barrier_insts: Vec<(usize, u32)> = Vec::new();
        for (b, blk) in self.blocks.iter().enumerate() {
            for &id in &blk.body {
                if barrier_mode(self, id).is_some() {
                    barrier_insts.push((b, id));
                }
            }
        }
        if barrier_insts.is_empty() {
            return false;
        }

        let is_lds_ptr = |m: &Self, v: V| -> bool {
            matches!(m.types[m.type_of(v).0 as usize], TypeDef::Ptr(_, 3))
        };
        let is_uav_write = |m: &Self, id: u32| -> bool {
            match &m.insts[id as usize].op {
                Op::Call(f, _) => {
                    if effects[*f as usize] != Effect::Writes {
                        return false;
                    }
                    let name = m.funcs[*f as usize].name.as_str();
                    let short = name.strip_prefix("dx.op.").unwrap_or(name);
                    !(short == "barrier"
                        || short == "discard"
                        || short.starts_with("storeOutput")
                        || short.starts_with("storePatchConstant")
                        || short.starts_with("storeVertexOutput")
                        || short.starts_with("storePrimitiveOutput")
                        || short.starts_with("setMeshOutputCounts")
                        || short.starts_with("emitIndices"))
                }
                Op::Store(p, _) | Op::AtomicRmw(_, p, _) | Op::CmpXchg(p, _, _) => {
                    !matches!(m.types[m.type_of(*p).0 as usize], TypeDef::Ptr(_, 0 | 3))
                }
                _ => false,
            }
        };

        let mut changed = false;

        // Pass 1: forward CFG dataflow to strip UAV fence bit `2` when no UAV
        // write can reach the barrier since entry or a previous `mode & 2` barrier.
        let mut uav_in = vec![false; n];
        let mut uav_out = vec![false; n];
        let mut fp = true;
        while fp {
            fp = false;
            for b in 0..n {
                let mut dirty = uav_in[b];
                for &id in &self.blocks[b].body {
                    if let Some(mode) = barrier_mode(self, id) {
                        if mode & 2 != 0 {
                            dirty = false;
                        }
                    } else if is_uav_write(self, id) {
                        dirty = true;
                    }
                }
                if dirty != uav_out[b] {
                    uav_out[b] = dirty;
                    fp = true;
                }
                if dirty {
                    for &s in successors(self.blocks[b].term).iter() {
                        if s < n && !uav_in[s] {
                            uav_in[s] = true;
                            fp = true;
                        }
                    }
                }
            }
        }
        let mut clear_uav: Vec<(u32, u32)> = Vec::new();
        for b in 0..n {
            let mut dirty = uav_in[b];
            for &id in &self.blocks[b].body {
                if let Some(mode) = barrier_mode(self, id) {
                    if mode & 2 != 0 {
                        if !dirty {
                            let new_mode = mode & !2;
                            // DXIL requires every `dx.op.barrier` to retain at least one
                            // memory-barrier flag (`UAVFenceThreadGroup = 4` or `TGSMFence = 8`);
                            // never strip `UAVFenceGlobal` (`2`) from pure UAV barriers (`2` / `3`).
                            if (new_mode & (4 | 8)) != 0 {
                                clear_uav.push((id, new_mode));
                            }
                        } else {
                            dirty = false;
                        }
                    }
                } else if is_uav_write(self, id) {
                    dirty = true;
                }
            }
        }
        for (id, new_mode) in clear_uav {
            let mv = self.i32(new_mode);
            if let Op::Call(_, ref mut args) = self.insts[id as usize].op
                && args.len() > 1
            {
                args[1] = mv;
                changed = true;
            }
        }

        // Pass 2: single-wave LDS reduction barrier downgrade (`mode & !1`).
        let min_wave = self.wave_size.unwrap_or(self.host_wave_min);
        if min_wave < 16 {
            return changed;
        }
        let one_d = self.threads.is_some_and(|[x, y, z]| x > 1 && y == 1 && z == 1);
        let is_flat_tid = |m: &Self, v: V| -> bool {
            let V::Inst(id) = v else { return false };
            let Op::Call(f, args) = &m.insts[id as usize].op else {
                return false;
            };
            match m.funcs[*f as usize].name.as_str() {
                "dx.op.flattenedThreadIdInGroup.i32" => true,
                "dx.op.threadIdInGroup.i32" if one_d => {
                    args.get(1).and_then(|&c| m.int_k(c)) == Some((32, 0))
                }
                _ => false,
            }
        };
        let edge_tid_bound = |m: &Self, cond: V, taken: bool| -> Option<u32> {
            let V::Inst(cid) = cond else { return None };
            let Op::Cmp(p, x, y) = m.insts[cid as usize].op else {
                return None;
            };
            let (pred_eff, lhs_tid, k) = if is_flat_tid(m, x) {
                let (_, k) = m.int_k(y)?;
                (p, true, k)
            } else if is_flat_tid(m, y) {
                let (_, k) = m.int_k(x)?;
                (p, false, k)
            } else {
                return None;
            };
            // Normalize into `(tid OP k)` for the branch direction `taken`.
            let op = if lhs_tid {
                pred_eff
            } else {
                match pred_eff {
                    pred::IUGT => pred::IULT,
                    pred::IUGE => pred::IULE,
                    pred::IULT => pred::IUGT,
                    pred::IULE => pred::IUGE,
                    pred::SGT => pred::SLT,
                    pred::SGE => pred::SLE,
                    pred::SLT => pred::SGT,
                    pred::SLE => pred::SGE,
                    other => other,
                }
            };
            let eff = if taken {
                op
            } else {
                match op {
                    pred::EQ => pred::NE,
                    pred::NE => pred::EQ,
                    pred::IULT => pred::IUGE,
                    pred::IUGE => pred::IULT,
                    pred::IULE => pred::IUGT,
                    pred::IUGT => pred::IULE,
                    pred::SLT => pred::SGE,
                    pred::SGE => pred::SLT,
                    pred::SLE => pred::SGT,
                    pred::SGT => pred::SLE,
                    _ => return None,
                }
            };
            let k32 = u32::try_from(k).ok()?;
            match eff {
                pred::IULT => Some(k32),
                pred::IULE => k32.checked_add(1),
                pred::EQ => k32.checked_add(1),
                pred::SLT if (k32 as i32) >= 0 => Some(k32),
                pred::SLE if (k32 as i32) >= 0 => k32.checked_add(1),
                _ => None,
            }
        };

        // Compute per-block exact upper bound `tid_ub[b]` (every lane reaching
        // block `b` has `flattened_tid < tid_ub[b]`).
        let group_size = self
            .threads
            .map(|[x, y, z]| x.saturating_mul(y).saturating_mul(z))
            .unwrap_or(u32::MAX);
        let mut tid_ub = vec![0u32; n];
        tid_ub[0] = group_size;
        let mut work_ub = vec![0usize];
        while let Some(b) = work_ub.pop() {
            let cur = tid_ub[b];
            match self.blocks[b].term {
                Some(Term::Br(t)) if t < n => {
                    let next = tid_ub[t].max(cur);
                    if next != tid_ub[t] {
                        tid_ub[t] = next;
                        work_ub.push(t);
                    }
                }
                Some(Term::CondBr(c, t, f)) => {
                    for (dst, taken) in [(t, true), (f, false)] {
                        if dst < n {
                            let edge = edge_tid_bound(self, c, taken).map_or(cur, |b_ub| cur.min(b_ub));
                            let next = tid_ub[dst].max(edge);
                            if next != tid_ub[dst] {
                                tid_ub[dst] = next;
                                work_ub.push(dst);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        let is_lds_access = |m: &Self, id: u32| -> bool {
            match &m.insts[id as usize].op {
                Op::Load(p) | Op::Store(p, _) | Op::AtomicRmw(_, p, _) | Op::CmpXchg(p, _, _) => {
                    is_lds_ptr(m, *p)
                }
                _ => false,
            }
        };

        let mut preds: Vec<Vec<usize>> = vec![Vec::new(); n];
        for b in 0..n {
            for &s in successors(self.blocks[b].term).iter() {
                if s < n {
                    preds[s].push(b);
                }
            }
        }

        // Iteratively downgrade pure-LDS barriers whose reaching LDS accesses
        // (both reads and writes, preventing RAW/WAR/WAW) AND reachable LDS
        // accesses before the next group-sync barrier stay inside Wave 0.
        for &(_bar_blk, bar_id) in &barrier_insts {
            let Some(mode) = barrier_mode(self, bar_id) else {
                continue;
            };
            // Only downgrade pure group-sync + LDS fence barriers (`1 | 8 = 9`).
            if mode != (1 | 8) {
                continue;
            }
            // Forward fixed point: max `tid_ub` of any LDS access reaching `bar_id`
            // without crossing a barrier that still has GroupSync bit `1`.
            let mut w_in = vec![0u32; n];
            let mut w_out = vec![0u32; n];
            let mut w_at_bar = 0u32;
            let mut fchg = true;
            while fchg {
                fchg = false;
                for b in 0..n {
                    let mut cur = w_in[b];
                    let bub = tid_ub[b];
                    for &id in &self.blocks[b].body {
                        if id == bar_id {
                            w_at_bar = w_at_bar.max(cur);
                        }
                        if let Some(m) = barrier_mode(self, id) {
                            if (m & (1 | 8)) == (1 | 8) && id != bar_id {
                                cur = 0;
                            }
                        } else if is_lds_access(self, id) {
                            cur = cur.max(bub);
                        }
                    }
                    if cur != w_out[b] {
                        w_out[b] = cur;
                        fchg = true;
                    }
                    if cur > 0 {
                        for &s in successors(self.blocks[b].term).iter() {
                            if s < n && cur > w_in[s] {
                                w_in[s] = cur;
                                fchg = true;
                            }
                        }
                    }
                }
            }
            if w_at_bar > min_wave {
                continue;
            }
            // Backward fixed point: max `tid_ub` of any LDS access (read or write)
            // reachable AFTER `bar_id` before crossing any OTHER barrier with bit `1`.
            let mut a_in = vec![0u32; n];
            let mut a_out = vec![0u32; n];
            let mut a_after_bar = 0u32;
            let mut bchg = true;
            while bchg {
                bchg = false;
                for b in (0..n).rev() {
                    let mut cur = a_out[b];
                    let bub = tid_ub[b];
                    for &id in self.blocks[b].body.iter().rev() {
                        if id == bar_id {
                            a_after_bar = a_after_bar.max(cur);
                        }
                        if let Some(m) = barrier_mode(self, id) {
                            if (m & (1 | 8)) == (1 | 8) && id != bar_id {
                                cur = 0;
                            }
                        } else if is_lds_access(self, id) {
                            cur = cur.max(bub);
                        }
                    }
                    if cur != a_in[b] {
                        a_in[b] = cur;
                        bchg = true;
                    }
                    if cur > 0 {
                        for &p in &preds[b] {
                            if cur > a_out[p] {
                                a_out[p] = cur;
                                bchg = true;
                            }
                        }
                    }
                }
            }
            if a_after_bar <= min_wave {
                // Keep LDS memory fence bit `8`, drop cross-wave sync bit `1`.
                let new_mode = (mode & !1) | 8;
                let mv = self.i32(new_mode);
                if let Op::Call(_, ref mut args) = self.insts[bar_id as usize].op
                    && args.len() > 1
                {
                    args[1] = mv;
                    changed = true;
                }
            }
        }
        changed
    }

    /// Marks large texture/atomic/nested natural loops with `!llvm.loop`
    /// (`!"llvm.loop.unroll.disable"`) so host drivers (e.g. `amdxc64` on
    /// `CS_ComputeLuminanceBilateralGrid` `fd465200`) do not over-unroll
    /// constant-trip nested loops past L0 I-cache (>32 KB).
    pub(super) fn mark_no_unroll_large_loops(&mut self) -> bool {
        let n = self.blocks.len();
        if n < 2 {
            return false;
        }
        let tree = self.dominator_tree();
        // Collect all natural loops `(header, latch, body_blocks)`.
        let mut loops: Vec<(usize, usize, Vec<bool>)> = Vec::new();
        for &h in &tree.order {
            for &latch in &tree.preds[h] {
                if latch >= n || !Self::dominates(&tree.idom, h, latch) {
                    continue;
                }
                if !matches!(self.blocks[latch].term, Some(Term::Br(_) | Term::CondBr(..))) {
                    continue;
                }
                let mut in_loop = vec![false; n];
                in_loop[h] = true;
                let mut work = Vec::new();
                if latch != h {
                    in_loop[latch] = true;
                    work.push(latch);
                }
                while let Some(b) = work.pop() {
                    for &p in &tree.preds[b] {
                        if p < n && !in_loop[p] {
                            in_loop[p] = true;
                            work.push(p);
                        }
                    }
                }
                loops.push((h, latch, in_loop));
            }
        }
        if loops.is_empty() {
            return false;
        }
        let is_heavy_mem = |id: u32| -> bool {
            match &self.insts[id as usize].op {
                Op::AtomicRmw(..) | Op::CmpXchg(..) => true,
                Op::Call(f, _) => {
                    let name = self.funcs[*f as usize].name.as_str();
                    let short = name.strip_prefix("dx.op.").unwrap_or(name);
                    short.starts_with("sample")
                        || short.starts_with("textureLoad")
                        || short.starts_with("textureStore")
                        || short.starts_with("textureGather")
                        || short.starts_with("bufferLoad")
                        || short.starts_with("rawBufferLoad")
                        || short.starts_with("bufferStore")
                        || short.starts_with("rawBufferStore")
                        || short.starts_with("atomic")
                }
                _ => false,
            }
        };
        // Find an entry-block `dx.op.groupId.i32` (guaranteed `<= 65535 < u32::MAX`
        // in D3D12 `Dispatch`) so we can materialize an opaque group-uniform runtime
        // constant (`select (icmp ne groupId, -1), k, 0`) in Block 0 when `amdxc64`
        // ignores `!llvm.loop.unroll.disable` on small constant trip counts (`<= 256`).
        let entry_gid = self.threads.and_then(|_| {
            self.blocks[0].body.iter().copied().find(|&id| {
                matches!(
                    &self.insts[id as usize].op,
                    Op::Call(f, _) if self.funcs[*f as usize].name == "dx.op.groupId.i32"
                )
            })
        });
        let mut always_true: Option<V> = None;
        let mut opaque_k: HashMap<u64, V> = HashMap::new();
        let mut to_obscure: Vec<(u32, bool, u64)> = Vec::new();
        let mut changed = false;
        for (idx, &(h, latch, ref in_loop)) in loops.iter().enumerate() {
            let mut body_insts = 0usize;
            let mut mem_ops = 0usize;
            for (b, &inside) in in_loop.iter().enumerate() {
                if !inside {
                    continue;
                }
                body_insts += self.blocks[b].body.len();
                for &id in &self.blocks[b].body {
                    if is_heavy_mem(id) {
                        mem_ops += 1;
                    }
                }
            }
            let has_inner = loops
                .iter()
                .enumerate()
                .any(|(j, &(oh, _, _))| j != idx && oh != h && in_loop[oh]);
            if (has_inner && body_insts >= 80 && mem_ops >= 2)
                || (body_insts >= 90 && mem_ops >= 3)
                || body_insts >= 150
            {
                if !self.blocks[latch].no_unroll {
                    self.blocks[latch].no_unroll = true;
                    changed = true;
                }
                if entry_gid.is_some()
                    && let Some(Term::CondBr(cond, _, _)) = self.blocks[latch].term
                {
                    let mut cmp_work = vec![cond];
                    while let Some(v) = cmp_work.pop() {
                        let V::Inst(cid) = v else { continue };
                        if self.loop_counters.contains(&cid) {
                            continue;
                        }
                        match self.insts[cid as usize].op {
                            Op::Bin(Bin::Or | Bin::And, a, b) => {
                                cmp_work.push(a);
                                cmp_work.push(b);
                            }
                            Op::Cmp(p, x, y) if p >= pred::EQ => {
                                if let Some((32, k)) = self.int_k(y)
                                    && k > 0
                                    && k <= 256
                                    && matches!(x, V::Inst(_))
                                {
                                    to_obscure.push((cid, false, k));
                                } else if let Some((32, k)) = self.int_k(x)
                                    && k > 0
                                    && k <= 256
                                    && matches!(y, V::Inst(_))
                                {
                                    to_obscure.push((cid, true, k));
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        if let Some(gid) = entry_gid
            && !to_obscure.is_empty()
        {
            let neg1 = self.i32(u32::MAX);
            let zero = self.i32(0);
            for (cid, lhs, k) in to_obscure {
                let cond = *always_true.get_or_insert_with(|| {
                    self.cmp(0, pred::NE, V::Inst(gid), neg1)
                });
                let ok = *opaque_k.entry(k).or_insert_with(|| {
                    let kv = self.i32(k as u32);
                    self.select(0, cond, kv, zero)
                });
                if let Op::Cmp(_, ref mut x, ref mut y) = self.insts[cid as usize].op {
                    if lhs {
                        *x = ok;
                    } else {
                        *y = ok;
                    }
                    changed = true;
                }
            }
        }
        changed
    }

    /// Eliminates `dx.op.waveReadLaneFirst.*(v)` and pixel helper-lane wrappers
    /// `select(isHelperLane(), x, waveReadLaneFirst(x))` when `v`/`x` is provably
    /// wave-uniform at that point (including across nested `WaveActive*`-seeded
    /// natural-loop PHIs whose divergent interior branches reconverge cleanly via
    /// post-dominance before any exit), and clears `nonUniformIndex` on
    /// `dx.op.createHandleFromHeap` when its index is provably wave-uniform.
    pub(super) fn fold_uniform_wave_reads(&mut self) -> bool {
        if self.blocks.is_empty() {
            return false;
        }
        let global_uni = self.wave_uniform_set();
        let tree = self.dominator_tree();
        let n = self.blocks.len();
        let mut rpo_pos = vec![usize::MAX; n];
        for (pos, &b) in tree.order.iter().enumerate() {
            rpo_pos[b] = pos;
        }
        let mut reducible = true;
        let mut loop_membership: Vec<Vec<usize>> = vec![Vec::new(); n];
        let mut loop_by_hdr: HashMap<usize, Vec<bool>> = HashMap::new();
        let mut loop_id = 0usize;
        for &b in &tree.order {
            for &s in successors(self.blocks[b].term).iter() {
                if s >= n || rpo_pos[s] == usize::MAX {
                    continue;
                }
                if rpo_pos[s] <= rpo_pos[b] {
                    if !Self::dominates(&tree.idom, s, b) {
                        reducible = false;
                        break;
                    }
                    let mut in_loop = vec![false; n];
                    in_loop[s] = true;
                    let mut work = Vec::new();
                    if b != s {
                        in_loop[b] = true;
                        work.push(b);
                    }
                    while let Some(cur) = work.pop() {
                        for &p in &tree.preds[cur] {
                            if p < n && !in_loop[p] && Self::dominates(&tree.idom, s, p) {
                                in_loop[p] = true;
                                work.push(p);
                            }
                        }
                    }
                    let entry = loop_by_hdr.entry(s).or_insert_with(|| vec![false; n]);
                    for (blk_i, &inside) in in_loop.iter().enumerate() {
                        if inside {
                            loop_membership[blk_i].push(loop_id);
                            entry[blk_i] = true;
                        }
                    }
                    loop_id += 1;
                }
            }
            if !reducible {
                break;
            }
        }
        let is_helper_lane = |v: V| -> bool {
            let V::Inst(i) = v else { return false };
            matches!(
                &self.insts[i as usize].op,
                Op::Call(f, _) if self.funcs.get(*f as usize).is_some_and(|fn_| fn_.name == "dx.op.isHelperLane.i1")
            )
        };
        let rlf_arg = |v: V| -> Option<V> {
            let V::Inst(i) = v else { return None };
            let Op::Call(f, args) = &self.insts[i as usize].op else {
                return None;
            };
            let fn_ = self.funcs.get(*f as usize)?;
            if fn_.name.starts_with("dx.op.waveReadLaneFirst.")
                && args.first().is_some_and(|&op| self.int_k(op) == Some((32, 118)))
            {
                args.get(1).copied()
            } else {
                None
            }
        };
        let inst_propagates_uni = |id: u32, is_u: &dyn Fn(V) -> bool| -> bool {
            match &self.insts[id as usize].op {
                Op::Bin(_, a, b) | Op::Cmp(_, a, b) => is_u(*a) && is_u(*b),
                Op::Cast(_, v) | Op::Extract(v, _) => is_u(*v),
                Op::Select(c, t, f) => {
                    if is_u(*c) && is_u(*t) && is_u(*f) {
                        true
                    } else if is_helper_lane(*c) {
                        (rlf_arg(*f) == Some(*t) && is_u(*t))
                            || (rlf_arg(*t) == Some(*f) && is_u(*f))
                    } else {
                        false
                    }
                }
                Op::Gep(_, base, idx) => is_u(*base) && idx.iter().all(|&v| is_u(v)),
                Op::Load(ptr) => {
                    is_u(*ptr) && {
                        let mut cur = *ptr;
                        for _ in 0..4 {
                            match cur {
                                V::Inst(j) => match &self.insts[j as usize].op {
                                    Op::Gep(_, base, _) | Op::Cast(Cast::Bitcast, base) => cur = *base,
                                    _ => break,
                                },
                                _ => break,
                            }
                        }
                        matches!(cur, V::Global(g) if {
                            let gl = &self.globals[g as usize];
                            gl.init.is_some() && !gl.writable
                        })
                    }
                }
                Op::Call(f, args) => {
                    let Some(func) = self.funcs.get(*f as usize) else {
                        return false;
                    };
                    let name = func.name.as_str();
                    let short = name.strip_prefix("dx.op.").unwrap_or(name);
                    if short.starts_with("groupId.")
                        || short.starts_with("waveReadLaneFirst.")
                        || short.starts_with("waveActiveAllEqual.")
                        || short.starts_with("waveActiveOp.")
                        || short.starts_with("waveActiveBit.")
                        || short == "waveAnyTrue"
                        || short == "waveAllTrue"
                        || short == "waveActiveBallot"
                    {
                        true
                    } else if short.starts_with("waveReadLaneAt.") {
                        args.get(2).is_some_and(|&lane| is_u(lane))
                    } else if short == "createHandleFromBinding" {
                        args.get(3).is_none_or(|&nu| self.int_k(nu) == Some((1, 0)))
                            && args.get(2).is_none_or(|&idx| is_u(idx))
                    } else if name == "dx.op.createHandleFromHeap" {
                        args.get(1).is_some_and(|&idx| is_u(idx))
                    } else if short == "annotateHandle" {
                        args.get(1).is_some_and(|&h| is_u(h))
                    } else if short == "getDimensions" {
                        args.get(1).is_some_and(|&h| is_u(h))
                            && args.get(2).is_none_or(|&mip| {
                                matches!(mip, V::Const(c) if matches!(self.consts[c as usize].1, Const::Undef))
                                    || is_u(mip)
                            })
                    } else if short.starts_with("cbufferLoadLegacy.") {
                        args.get(1).is_some_and(|&h| is_u(h))
                            && args.get(2).is_some_and(|&row| is_u(row))
                    } else if short.starts_with("rawBufferLoad.") || short.starts_with("bufferLoad.") {
                        self.raw_srv_key(id, 0).is_some()
                            && args.get(1).is_some_and(|&h| is_u(h))
                            && args.get(2).is_some_and(|&idx| is_u(idx))
                            && args.get(3).is_none_or(|&off| {
                                matches!(
                                    off,
                                    V::Const(c) if matches!(self.consts[c as usize].1, Const::Undef)
                                ) || is_u(off)
                            })
                    } else if short.starts_with("textureLoad.")
                        || short.starts_with("sampleLevel.")
                        || short.starts_with("sampleCmpLevelZero.")
                    {
                        self.tex_srv_key(id, 0).is_some()
                            && args.iter().skip(1).all(|&a| {
                                matches!(a, V::Const(c) if matches!(self.consts[c as usize].1, Const::Undef))
                                    || is_u(a)
                            })
                    } else if short.starts_with("unary.")
                        || short.starts_with("unaryBits.")
                        || short.starts_with("binary.")
                        || short.starts_with("tertiary.")
                        || short.starts_with("isSpecialFloat.")
                        || short == "legacyF16ToF32"
                        || short == "legacyF32ToF16"
                        || short == "fdot2"
                        || short.starts_with("dot")
                    {
                        args.iter().skip(1).all(|&a| is_u(a))
                    } else {
                        false
                    }
                }
                _ => false,
            }
        };

        // Checks that every active lane at `stop` either all take the edge out
        // of `pred` together or none do: `pred`'s own branch must be uniform,
        // and any divergent branch `x` in the backward slice `stop..pred` must
        // strictly post-dominate-reconverge at an interior block `m` (`!= stop`)
        // before any path from `x` can reach `pred`'s exit, leave the slice, or
        // loop back to `stop`.
        let edge_ctrl_uniform = |stop: usize, pred: usize, is_u: &dyn Fn(V) -> bool| -> bool {
            if pred >= n || stop >= n || tree.idom[pred] == usize::MAX {
                return false;
            }
            if matches!(self.blocks[pred].term, Some(Term::CondBr(c, _, _)) if !is_u(c)) {
                return false;
            }
            if stop == pred {
                return true;
            }
            let mut idx_of = vec![usize::MAX; n];
            let mut region = Vec::new();
            let mut stack = vec![pred];
            idx_of[pred] = 0;
            region.push(pred);
            while let Some(x) = stack.pop() {
                if x == stop {
                    continue;
                }
                if x == 0 {
                    return false;
                }
                for &p in &tree.preds[x] {
                    if p < n && idx_of[p] == usize::MAX {
                        idx_of[p] = region.len();
                        region.push(p);
                        stack.push(p);
                    }
                }
            }
            if idx_of[stop] == usize::MAX {
                return false;
            }
            let k = region.len();
            let mut div_nodes: Vec<usize> = Vec::new();
            for (i, &u) in region.iter().enumerate() {
                if u == pred {
                    continue;
                }
                if let Some(Term::CondBr(c, _, _)) = self.blocks[u].term
                    && !is_u(c)
                {
                    div_nodes.push(i);
                }
            }
            if div_nodes.is_empty() {
                return true;
            }
            // Build cut graph: `k = EXIT_PRED`, `k + 1 = EXIT_OUT`, `k + 2 = EXIT_ROOT`.
            let exit_pred = k;
            let exit_out = k + 1;
            let exit_root = k + 2;
            let total = k + 3;
            let mut fwd: Vec<Vec<usize>> = vec![Vec::new(); total];
            let mut rev: Vec<Vec<usize>> = vec![Vec::new(); total];
            fwd[exit_pred].push(exit_root);
            rev[exit_root].push(exit_pred);
            fwd[exit_out].push(exit_root);
            rev[exit_root].push(exit_out);
            for (i, &u) in region.iter().enumerate() {
                if u == pred {
                    fwd[i].push(exit_pred);
                    rev[exit_pred].push(i);
                } else {
                    let succs = successors(self.blocks[u].term);
                    if succs.is_empty() {
                        fwd[i].push(exit_out);
                        rev[exit_out].push(i);
                    } else {
                        for &s in succs.iter() {
                            let tgt = if s < n && idx_of[s] != usize::MAX && s != stop {
                                idx_of[s]
                            } else {
                                exit_out
                            };
                            if !fwd[i].contains(&tgt) {
                                fwd[i].push(tgt);
                                rev[tgt].push(i);
                            }
                        }
                    }
                }
            }
            // Reverse-graph DFS from `exit_root` to obtain RPO for Cooper-Harvey-Kennedy ipdom.
            let mut seen = vec![false; total];
            let mut post = Vec::with_capacity(total);
            let mut dfs_stk: Vec<(usize, usize)> = vec![(exit_root, 0)];
            seen[exit_root] = true;
            while let Some((u, next_i)) = dfs_stk.pop() {
                if next_i < rev[u].len() {
                    let v = rev[u][next_i];
                    dfs_stk.push((u, next_i + 1));
                    if !seen[v] {
                        seen[v] = true;
                        dfs_stk.push((v, 0));
                    }
                } else {
                    post.push(u);
                }
            }
            post.reverse();
            let mut rev_rpo_pos = vec![usize::MAX; total];
            for (pos, &u) in post.iter().enumerate() {
                rev_rpo_pos[u] = pos;
            }
            let mut ipdom = vec![usize::MAX; total];
            ipdom[exit_root] = exit_root;
            let intersect = |mut a: usize, mut b: usize, ipdom: &[usize]| -> usize {
                while a != b {
                    while rev_rpo_pos[a] > rev_rpo_pos[b] {
                        a = ipdom[a];
                    }
                    while rev_rpo_pos[b] > rev_rpo_pos[a] {
                        b = ipdom[b];
                    }
                }
                a
            };
            let mut changed_pd = true;
            while changed_pd {
                changed_pd = false;
                for &u in &post {
                    if u == exit_root {
                        continue;
                    }
                    let mut new_pd = usize::MAX;
                    for &s in &fwd[u] {
                        if ipdom[s] != usize::MAX {
                            new_pd = if new_pd == usize::MAX {
                                s
                            } else {
                                intersect(new_pd, s, &ipdom)
                            };
                        }
                    }
                    if new_pd != ipdom[u] {
                        ipdom[u] = new_pd;
                        changed_pd = true;
                    }
                }
            }
            for i in div_nodes {
                let m = ipdom[i];
                if m >= k || region[m] == stop {
                    return false;
                }
                if !fwd[i].iter().all(|&s| s < k && ipdom[s] != usize::MAX) {
                    return false;
                }
            }
            true
        };

        let mut repl: Vec<Option<V>> = vec![None; self.insts.len()];
        let mut clear_nu: Vec<usize> = Vec::new();
        let mut any_repl = false;
        let mut local_uni: Vec<HashSet<u32>> = vec![HashSet::new(); n];

        for &b in &tree.order {
            let can_inherit = reducible && b != 0 && {
                let p = tree.idom[b];
                p < n
                    && loop_membership[p]
                        .iter()
                        .all(|l| loop_membership[b].contains(l))
            };
            let mut cur_uni = if can_inherit {
                local_uni[tree.idom[b]].clone()
            } else {
                HashSet::new()
            };

            // Solve uniform loop PHIs via optimistic greatest-fixpoint across
            // `b`'s entire natural loop (including nested inner loops).
            if can_inherit
                && let Some(in_loop) = loop_by_hdr.get(&b)
                && !self.blocks[b].phis.is_empty()
            {
                let mut non_back_preds: Vec<usize> = Vec::new();
                let mut back_preds: Vec<usize> = Vec::new();
                for &p in &tree.preds[b] {
                    if p < n && Self::dominates(&tree.idom, b, p) {
                        back_preds.push(p);
                    } else if p < n {
                        non_back_preds.push(p);
                    }
                }
                if non_back_preds.len() == 1 && !back_preds.is_empty() {
                    let pre = non_back_preds[0];
                    if pre == tree.idom[b] {
                        let loop_rpo: Vec<usize> = tree
                            .order
                            .iter()
                            .copied()
                            .filter(|&x| in_loop[x])
                            .collect();
                        let mut cand_phis: Vec<(usize, u32)> = Vec::new();
                        let mut has_hdr_cand = false;
                        for &lb in &loop_rpo {
                            for &pid in &self.blocks[lb].phis {
                                let Op::Phi(inc) = &self.insts[pid as usize].op else {
                                    continue;
                                };
                                if lb == b {
                                    let entry_ok = inc.iter().any(|&(v, from)| {
                                        from == pre
                                            && match v {
                                                V::Const(_) | V::Global(_) | V::Func(_) => true,
                                                V::Inst(u) => {
                                                    global_uni[u as usize] || cur_uni.contains(&u)
                                                }
                                            }
                                    });
                                    if entry_ok {
                                        cand_phis.push((lb, pid));
                                        has_hdr_cand = true;
                                    }
                                } else {
                                    cand_phis.push((lb, pid));
                                }
                            }
                        }
                        if has_hdr_cand {
                            loop {
                                let mut u_loop: HashSet<u32> = cur_uni.clone();
                                for &(_, pid) in &cand_phis {
                                    u_loop.insert(pid);
                                }
                                for &lb in &loop_rpo {
                                    for &id in &self.blocks[lb].body {
                                        let is_u = |v: V| match v {
                                            V::Const(_) | V::Global(_) | V::Func(_) => true,
                                            V::Inst(u) => {
                                                global_uni[u as usize] || u_loop.contains(&u)
                                            }
                                        };
                                        if inst_propagates_uni(id, &is_u) {
                                            u_loop.insert(id);
                                        }
                                    }
                                }
                                let is_u_final = |v: V| match v {
                                    V::Const(_) | V::Global(_) | V::Func(_) => true,
                                    V::Inst(u) => global_uni[u as usize] || u_loop.contains(&u),
                                };
                                let outer_back_ok = back_preds
                                    .iter()
                                    .all(|&latch| edge_ctrl_uniform(b, latch, &is_u_final));
                                if !outer_back_ok {
                                    cand_phis.clear();
                                    break;
                                }
                                let mut ctrl_cache: HashMap<(usize, usize), bool> = HashMap::new();
                                let prev_len = cand_phis.len();
                                cand_phis.retain(|&(lb, pid)| {
                                    let Op::Phi(inc) = &self.insts[pid as usize].op else {
                                        return false;
                                    };
                                    if lb == b {
                                        inc.iter().all(|&(v, from)| from == pre || is_u_final(v))
                                    } else {
                                        inc.iter().all(|&(v, pred)| {
                                            if !is_u_final(v) || pred >= n || !in_loop[pred] {
                                                return false;
                                            }
                                            let stop = if Self::dominates(&tree.idom, lb, pred) {
                                                lb
                                            } else {
                                                tree.idom[lb]
                                            };
                                            *ctrl_cache
                                                .entry((stop, pred))
                                                .or_insert_with(|| {
                                                    edge_ctrl_uniform(stop, pred, &is_u_final)
                                                })
                                        })
                                    }
                                });
                                if cand_phis.len() == prev_len
                                    || !cand_phis.iter().any(|&(lb, _)| lb == b)
                                {
                                    break;
                                }
                            }
                            for (lb, pid) in cand_phis {
                                if lb == b {
                                    cur_uni.insert(pid);
                                }
                            }
                        }
                    }
                }
            }

            for &id in &self.blocks[b].body {
                let is_u = |repl: &[Option<V>], v: V, local: &HashSet<u32>| {
                    let v = resolve(repl, v);
                    match v {
                        V::Const(_) | V::Global(_) | V::Func(_) => true,
                        V::Inst(u) => global_uni[u as usize] || local.contains(&u),
                    }
                };
                match &self.insts[id as usize].op {
                    Op::Select(c, t, f) => {
                        let rt = resolve(&repl, *t);
                        let rf = resolve(&repl, *f);
                        if rt == rf {
                            repl[id as usize] = Some(rt);
                            any_repl = true;
                            if is_u(&repl, rt, &cur_uni) {
                                cur_uni.insert(id);
                            }
                        } else if is_helper_lane(*c)
                            && ((rlf_arg(*f).map(|a| resolve(&repl, a)) == Some(rt)
                                && is_u(&repl, rt, &cur_uni))
                                || (rlf_arg(*t).map(|a| resolve(&repl, a)) == Some(rf)
                                    && is_u(&repl, rf, &cur_uni)))
                        {
                            let x = if rlf_arg(*f).map(|a| resolve(&repl, a)) == Some(rt) {
                                rt
                            } else {
                                rf
                            };
                            repl[id as usize] = Some(x);
                            any_repl = true;
                            cur_uni.insert(id);
                        } else if is_u(&repl, *c, &cur_uni)
                            && is_u(&repl, *t, &cur_uni)
                            && is_u(&repl, *f, &cur_uni)
                        {
                            cur_uni.insert(id);
                        }
                    }
                    Op::Call(f, args) => {
                        let Some(func) = self.funcs.get(*f as usize) else {
                            continue;
                        };
                        let name = func.name.as_str();
                        let short = name.strip_prefix("dx.op.").unwrap_or(name);
                        if short == "discard" {
                            // Surviving lanes remain uniform for already-computed values.
                        } else if name.starts_with("dx.op.waveReadLaneFirst.")
                            && args.first().is_some_and(|&op| self.int_k(op) == Some((32, 118)))
                        {
                            if let Some(&arg) = args.get(1)
                                && is_u(&repl, arg, &cur_uni)
                            {
                                repl[id as usize] = Some(resolve(&repl, arg));
                                any_repl = true;
                            }
                            cur_uni.insert(id);
                        } else if name == "dx.op.createHandleFromHeap" {
                            if let Some(&idx) = args.get(1)
                                && is_u(&repl, idx, &cur_uni)
                            {
                                if args
                                    .get(3)
                                    .is_some_and(|&nu| self.int_k(nu) == Some((1, 1)))
                                {
                                    clear_nu.push(id as usize);
                                }
                                cur_uni.insert(id);
                            }
                        } else {
                            let u_fn = |v: V| is_u(&repl, v, &cur_uni);
                            if inst_propagates_uni(id, &u_fn) {
                                cur_uni.insert(id);
                            }
                        }
                    }
                    _ => {
                        let u_fn = |v: V| is_u(&repl, v, &cur_uni);
                        if inst_propagates_uni(id, &u_fn) {
                            cur_uni.insert(id);
                        }
                    }
                }
            }
            local_uni[b] = cur_uni;
        }
        if !any_repl && clear_nu.is_empty() {
            return false;
        }
        if !clear_nu.is_empty() {
            let f_false = self.bool(false);
            for id in clear_nu {
                if let Op::Call(_, ref mut args) = self.insts[id].op {
                    args[3] = f_false;
                }
            }
        }
        if any_repl {
            for inst in &mut self.insts {
                map_operands(&mut inst.op, |v| resolve(&repl, v));
            }
            for blk in &mut self.blocks {
                if let Some(Term::CondBr(c, t, f)) = blk.term {
                    blk.term = Some(Term::CondBr(resolve(&repl, c), t, f));
                }
            }
        }
        true
    }

    /// Blocks `amdxc64`'s speculative LLVM `LICM` from hoisting dozens of cold
    /// constant-offset `rawBufferLoad`s out of huge compute loops (which overflows
    /// RDNA4's 104-SGPR budget, causing 100-300 `v_writelane`/`v_readlane` SGPR
    /// spills into VGPRs and dozens of preheader `s_wait_kmcnt 0` stalls).
    ///
    /// Folds constant-flag-PHI or branch-correlated `select`s in merge blocks directly
    /// into PHIs when net PHI count does not grow (killing dead flag PHIs, redundant
    /// `v_cndmask_b32` banks, and long-lived non-taken incoming VGPR ranges).
    ///
    /// Preserves structured 2/3-pred CFG topology: when a flag/value PHI passes through
    /// a 1-hop empty PHI-only trampoline predecessor `T -> B`, pushes the folded PHI
    /// arm into `T` rather than flattening `T` into `B` (avoiding 5+ pred unstructured
    /// merges that trigger `StructurizeCFG` / PHI-elimination copy-bank bloat on RDNA4).
    pub(super) fn fold_flag_phi_selects_and_trampolines(&mut self) -> bool {
        if self.blocks.len() <= 2 {
            return false;
        }
        let mut any_changed = false;
        for _ in 0..6 {
            let tree = self.dominator_tree();
            let (tin, tout, _, _) = self.dfs_and_loop_depths(&tree);
            let dominates = |a: usize, x: usize| tin[a] != 0 && tin[a] <= tin[x] && tout[x] <= tout[a];

            let n_inst = self.insts.len();
            let mut uses = vec![0u32; n_inst];
            let mut def_blk: Vec<Option<usize>> = vec![None; n_inst];
            for &b in &tree.order {
                for &p in &self.blocks[b].phis {
                    def_blk[p as usize] = Some(b);
                }
                for &id in &self.blocks[b].body {
                    def_blk[id as usize] = Some(b);
                }
            }
            for &b in &tree.order {
                for &p in &self.blocks[b].phis {
                    if let Op::Phi(ref inc) = self.insts[p as usize].op {
                        for &(v, _) in inc {
                            if let V::Inst(u) = v {
                                uses[u as usize] += 1;
                            }
                        }
                    }
                }
                for &id in &self.blocks[b].body {
                    for_each_operand(&self.insts[id as usize].op, |v| {
                        if let V::Inst(u) = v {
                            uses[u as usize] += 1;
                        }
                    });
                }
                if let Some(Term::CondBr(V::Inst(u), ..)) = self.blocks[b].term {
                    uses[u as usize] += 1;
                }
            }

            let eval_int_cmp = |p: u8, bits: u32, lhs: u64, rhs: u64| -> bool {
                let (sx, sy) = (signed(bits, lhs), signed(bits, rhs));
                match p {
                    pred::EQ => lhs == rhs,
                    pred::NE => lhs != rhs,
                    pred::IUGT => lhs > rhs,
                    pred::IUGE => lhs >= rhs,
                    pred::IULT => lhs < rhs,
                    pred::IULE => lhs <= rhs,
                    pred::SGT => sx > sy,
                    pred::SGE => sx >= sy,
                    pred::SLT => sx < sy,
                    pred::SLE => sx <= sy,
                    _ => false,
                }
            };

            enum EdgeCond {
                Const(bool),
                // Empty PHI-only trampoline `t` -> per-predecessor static bools.
                Tramp(Vec<(usize, bool)>),
            }

            let mut repls: HashMap<u32, V> = HashMap::new();
            for &b in &tree.order {
                let preds_b = &tree.preds[b];
                if preds_b.len() < 2 || self.blocks[b].phis.is_empty() || self.blocks[b].body.is_empty() {
                    continue;
                }
                let mut phi_map: HashMap<u32, Vec<(V, usize)>> =
                    HashMap::with_capacity(self.blocks[b].phis.len());
                let mut phis_clean = true;
                for &p in &self.blocks[b].phis {
                    let Op::Phi(ref inc) = self.insts[p as usize].op else {
                        phis_clean = false;
                        break;
                    };
                    if inc.len() != preds_b.len() {
                        phis_clean = false;
                        break;
                    }
                    phi_map.insert(p, inc.clone());
                }
                if !phis_clean {
                    continue;
                }
                // Identify empty PHI-only non-header trampoline predecessors of `b`.
                let mut tramp_phis: HashMap<usize, HashMap<u32, Vec<(V, usize)>>> = HashMap::new();
                for &pb in preds_b {
                    if pb != 0
                        && pb != b
                        && self.blocks[pb].body.is_empty()
                        && !self.blocks[pb].phis.is_empty()
                        && matches!(self.blocks[pb].term, Some(Term::Br(dst)) if dst == b)
                        && !tree.preds[pb].is_empty()
                        && !tree.preds[pb].iter().any(|&pp| dominates(pb, pp))
                    {
                        let mut tmap = HashMap::with_capacity(self.blocks[pb].phis.len());
                        let mut tok = true;
                        for &tp in &self.blocks[pb].phis {
                            let Op::Phi(ref tinc) = self.insts[tp as usize].op else {
                                tok = false;
                                break;
                            };
                            if tinc.len() != tree.preds[pb].len() {
                                tok = false;
                                break;
                            }
                            tmap.insert(tp, tinc.clone());
                        }
                        if tok {
                            tramp_phis.insert(pb, tmap);
                        }
                    }
                }

                // Per-condition `Select` user counts for each PHI in `b`.
                let mut phi_sel_uses_by_cond: HashMap<(u32, V), u32> = HashMap::new();
                for &id in &self.blocks[b].body {
                    if self.legacy.contains(&id) {
                        continue;
                    }
                    if let Op::Select(c, tv, fv) = self.insts[id as usize].op {
                        if let V::Inst(u) = tv && phi_map.contains_key(&u) {
                            *phi_sel_uses_by_cond.entry((u, c)).or_insert(0) += 1;
                        }
                        if let V::Inst(u) = fv && phi_map.contains_key(&u) {
                            *phi_sel_uses_by_cond.entry((u, c)).or_insert(0) += 1;
                        }
                    }
                }

                // Dominating split branch conditions partitioning `preds_b`.
                let mut dom_br_conds: Vec<(V, Vec<bool>)> = Vec::new();
                let mut cur = b;
                for _ in 0..4 {
                    let Some(idom) = tree.idom.get(cur).copied() else {
                        break;
                    };
                    if idom == cur || idom >= self.blocks.len() {
                        break;
                    }
                    cur = idom;
                    if let Some(Term::CondBr(br_c, s_t, s_f)) = self.blocks[cur].term
                        && s_t != s_f
                        && tree.preds[s_t].as_slice() == [cur]
                        && tree.preds[s_f].as_slice() == [cur]
                    {
                        let mut bits_vec = Vec::with_capacity(preds_b.len());
                        let mut all_split = true;
                        for &pb in preds_b {
                            if dominates(s_t, pb) {
                                bits_vec.push(true);
                            } else if dominates(s_f, pb) {
                                bits_vec.push(false);
                            } else {
                                all_split = false;
                                break;
                            }
                        }
                        if all_split {
                            dom_br_conds.push((br_c, bits_vec));
                        }
                    }
                }

                let eval_edge_cond = |cond: V| -> Option<Vec<EdgeCond>> {
                    let (base_c, inv) = match self.bool_not(cond) {
                        Some(nc) => (nc, true),
                        None => (cond, false),
                    };
                    let eval_val = |v: V, pb: usize, eval_k: &dyn Fn(u64) -> bool| -> Option<EdgeCond> {
                        if let Some((_, kv)) = self.int_k(v) {
                            return Some(EdgeCond::Const(eval_k(kv) ^ inv));
                        }
                        if let V::Inst(tp) = v
                            && let Some(tmap) = tramp_phis.get(&pb)
                            && let Some(tinc) = tmap.get(&tp)
                        {
                            let mut sub = Vec::with_capacity(tinc.len());
                            for &(tv, tpred) in tinc {
                                let (_, tkv) = self.int_k(tv)?;
                                sub.push((tpred, eval_k(tkv) ^ inv));
                            }
                            let first = sub[0].1;
                            if sub.iter().all(|&(_, bval)| bval == first) {
                                return Some(EdgeCond::Const(first));
                            }
                            return Some(EdgeCond::Tramp(sub));
                        }
                        None
                    };
                    // 1) Direct or negated `i1` PHI in `b`.
                    if let V::Inst(fp) = base_c
                        && let Some(inc) = phi_map.get(&fp)
                    {
                        let mut out = Vec::with_capacity(preds_b.len());
                        let mut ok = true;
                        for &pb in preds_b {
                            let Some(&(v, _)) = inc.iter().find(|&&(_, p)| p == pb) else {
                                ok = false;
                                break;
                            };
                            let Some(ec) = eval_val(v, pb, &|kv| kv != 0) else {
                                ok = false;
                                break;
                            };
                            out.push(ec);
                        }
                        if ok {
                            return Some(out);
                        }
                    }
                    // 2) Integer `icmp pred flag_phi, K` where `flag_phi` is a PHI in `b`.
                    if let V::Inst(ci) = base_c
                        && let Op::Cmp(p, ca, cb) = self.insts[ci as usize].op
                        && (pred::EQ..=pred::SLE).contains(&p)
                    {
                        let (fp, kv, bits, swapped) = match (ca, self.int_k(cb), self.int_k(ca), cb) {
                            (V::Inst(fp), Some((bits, kv)), _, _) if phi_map.contains_key(&fp) => {
                                (fp, kv, bits, false)
                            }
                            (_, _, Some((bits, kv)), V::Inst(fp)) if phi_map.contains_key(&fp) => {
                                (fp, kv, bits, true)
                            }
                            _ => (u32::MAX, 0, 0, false),
                        };
                        if fp != u32::MAX && let Some(inc) = phi_map.get(&fp) {
                            let mut out = Vec::with_capacity(preds_b.len());
                            let mut ok = true;
                            for &pb in preds_b {
                                let Some(&(v, _)) = inc.iter().find(|&&(_, pr)| pr == pb) else {
                                    ok = false;
                                    break;
                                };
                                let Some(ec) = eval_val(v, pb, &|cv| {
                                    if swapped {
                                        eval_int_cmp(p, bits, kv, cv)
                                    } else {
                                        eval_int_cmp(p, bits, cv, kv)
                                    }
                                }) else {
                                    ok = false;
                                    break;
                                };
                                out.push(ec);
                            }
                            if ok {
                                return Some(out);
                            }
                        }
                    }
                    // 3) Dominating split branch condition.
                    for (br_c, bits_vec) in &dom_br_conds {
                        if *br_c == cond {
                            return Some(bits_vec.iter().map(|&x| EdgeCond::Const(x)).collect());
                        }
                        if self.bool_not(cond) == Some(*br_c) || self.bool_not(*br_c) == Some(cond) {
                            return Some(bits_vec.iter().map(|&x| EdgeCond::Const(!x)).collect());
                        }
                    }
                    None
                };

                let val_avail_before = |v: V, blk: usize, is_b: bool| -> bool {
                    match v {
                        V::Inst(u) => {
                            if is_b && phi_map.contains_key(&u) {
                                true
                            } else if let Some(db) = def_blk[u as usize] {
                                db != blk && dominates(db, blk)
                            } else {
                                false
                            }
                        }
                        _ => true,
                    }
                };
                let resolve_at_b = |v: V, pb: usize| -> Option<V> {
                    if let V::Inst(u) = v
                        && let Some(inc) = phi_map.get(&u)
                    {
                        return inc.iter().find(|&&(_, p)| p == pb).map(|&(iv, _)| iv);
                    }
                    Some(v)
                };
                let resolve_at_tramp = |v: V, pb: usize, tpred: usize| -> Option<V> {
                    let at_pb = resolve_at_b(v, pb)?;
                    if let V::Inst(u) = at_pb
                        && let Some(tmap) = tramp_phis.get(&pb)
                        && let Some(tinc) = tmap.get(&u)
                    {
                        return tinc.iter().find(|&&(_, p)| p == tpred).map(|&(iv, _)| iv);
                    }
                    if val_avail_before(at_pb, pb, false) {
                        Some(at_pb)
                    } else {
                        None
                    }
                };

                // Pending PHI creation:
                // `(sel_id, sel_ty_raw, b_edges)` where each edge is either `Direct(v, pb)`
                // or `NewTrampPhi(pb, tramp_incoming)`.
                enum PendingEdge {
                    Direct(V, usize),
                    TrampPhi(usize, Vec<(V, usize)>),
                }
                let mut pending_new_phis: Vec<(u32, u32, Vec<PendingEdge>)> = Vec::new();
                for &sel_id in &self.blocks[b].body {
                    if self.legacy.contains(&sel_id) {
                        continue;
                    }
                    let Op::Select(cond, t_val, f_val) = self.insts[sel_id as usize].op else {
                        continue;
                    };
                    if !val_avail_before(t_val, b, true) || !val_avail_before(f_val, b, true) {
                        continue;
                    }
                    let Some(edge_cond) = eval_edge_cond(cond) else {
                        continue;
                    };
                    let mut edges: Vec<PendingEdge> = Vec::with_capacity(preds_b.len());
                    let mut all_direct = true;
                    let mut ok = true;
                    for (&pb, ec) in preds_b.iter().zip(edge_cond.iter()) {
                        match ec {
                            EdgeCond::Const(take_t) => {
                                let chosen = if *take_t { t_val } else { f_val };
                                let Some(rv) = resolve_at_b(chosen, pb) else {
                                    ok = false;
                                    break;
                                };
                                edges.push(PendingEdge::Direct(rv, pb));
                            }
                            EdgeCond::Tramp(sub) => {
                                let mut tinc = Vec::with_capacity(sub.len());
                                for &(tpred, take_t) in sub {
                                    let chosen = if take_t { t_val } else { f_val };
                                    let Some(rv) = resolve_at_tramp(chosen, pb, tpred) else {
                                        ok = false;
                                        break;
                                    };
                                    tinc.push((rv, tpred));
                                }
                                if !ok {
                                    break;
                                }
                                let first_tv = tinc[0].0;
                                if tinc.iter().all(|&(v, _)| v == first_tv) {
                                    edges.push(PendingEdge::Direct(first_tv, pb));
                                } else {
                                    all_direct = false;
                                    edges.push(PendingEdge::TrampPhi(pb, tinc));
                                }
                            }
                        }
                    }
                    if !ok {
                        continue;
                    }
                    let sel_ty = self.insts[sel_id as usize].ty;
                    if all_direct {
                        let incoming: Vec<(V, usize)> = edges
                            .iter()
                            .map(|e| match *e {
                                PendingEdge::Direct(v, pb) => (v, pb),
                                PendingEdge::TrampPhi(..) => unreachable!(),
                            })
                            .collect();
                        // Case (i): all incoming edges produce the exact same value.
                        let first_v = incoming[0].0;
                        if incoming.iter().all(|&(v, _)| v == first_v) {
                            repls.insert(sel_id, first_v);
                            continue;
                        }
                        // Case (ii): matches an existing PHI in `b` identically.
                        let mut matched_phi: Option<u32> = None;
                        for (&ep, einc) in &phi_map {
                            if self.insts[ep as usize].ty == sel_ty
                                && incoming.iter().all(|&(v, pb)| {
                                    einc.iter().any(|&(ev, epb)| epb == pb && ev == v)
                                })
                            {
                                matched_phi = Some(ep);
                                break;
                            }
                        }
                        if let Some(ep) = matched_phi {
                            repls.insert(sel_id, V::Inst(ep));
                            continue;
                        }
                    }
                    // Case (iii): folding kills a PHI in `b` used solely by `Select`s
                    // on `cond` (zero net PHI increase, eliminates select + dead live ranges).
                    let kills_phi = [t_val, f_val].into_iter().any(|v| {
                        if let V::Inst(u) = v
                            && phi_map.contains_key(&u)
                        {
                            let sel_u = phi_sel_uses_by_cond.get(&(u, cond)).copied().unwrap_or(0);
                            sel_u > 0 && sel_u == uses[u as usize]
                        } else {
                            false
                        }
                    });
                    if !kills_phi {
                        continue;
                    }
                    pending_new_phis.push((sel_id, sel_ty.0, edges));
                }

                let mut created_in_b: Vec<(u32, u32, Vec<(V, usize)>)> = Vec::new();
                let mut created_in_tramp: HashMap<usize, Vec<(u32, u32, Vec<(V, usize)>)>> =
                    HashMap::new();
                for (sel_id, sel_ty_raw, edges) in pending_new_phis {
                    let sel_ty = self.insts[sel_id as usize].ty;
                    let mut incoming: Vec<(V, usize)> = Vec::with_capacity(edges.len());
                    for e in edges {
                        match e {
                            PendingEdge::Direct(v, pb) => incoming.push((v, pb)),
                            PendingEdge::TrampPhi(pb, tinc) => {
                                let tlist = created_in_tramp.entry(pb).or_default();
                                if let Some(&(tp, _, _)) = tlist
                                    .iter()
                                    .find(|&&(_, ty_r, ref inc)| ty_r == sel_ty_raw && *inc == tinc)
                                {
                                    incoming.push((V::Inst(tp), pb));
                                } else {
                                    let new_tp = self.insts.len() as u32;
                                    self.insts.push(Inst {
                                        ty: sel_ty,
                                        op: Op::Phi(tinc.clone()),
                                        flags: 0,
                                        precise: false,
                                    });
                                    self.blocks[pb].phis.push(new_tp);
                                    tlist.push((new_tp, sel_ty_raw, tinc));
                                    incoming.push((V::Inst(new_tp), pb));
                                }
                            }
                        }
                    }
                    if let Some(&(np, _, _)) = created_in_b
                        .iter()
                        .find(|&&(_, ty_r, ref ninc)| ty_r == sel_ty_raw && *ninc == incoming)
                    {
                        repls.insert(sel_id, V::Inst(np));
                        continue;
                    }
                    let new_p = self.insts.len() as u32;
                    self.insts.push(Inst {
                        ty: sel_ty,
                        op: Op::Phi(incoming.clone()),
                        flags: 0,
                        precise: false,
                    });
                    self.blocks[b].phis.push(new_p);
                    created_in_b.push((new_p, sel_ty_raw, incoming));
                    repls.insert(sel_id, V::Inst(new_p));
                }
            }

            if repls.is_empty() {
                break;
            }
            let resolve_repl = |mut v: V| -> V {
                for _ in 0..16 {
                    if let V::Inst(u) = v
                        && let Some(&rv) = repls.get(&u)
                        && rv != v
                    {
                        v = rv;
                    } else {
                        break;
                    }
                }
                v
            };
            for &b in &tree.order {
                for &p in &self.blocks[b].phis {
                    if let Op::Phi(ref mut inc) = self.insts[p as usize].op {
                        for (v, _) in inc.iter_mut() {
                            *v = resolve_repl(*v);
                        }
                    }
                }
                self.blocks[b].body.retain(|id| !repls.contains_key(id));
                for &id in &self.blocks[b].body {
                    map_operands(&mut self.insts[id as usize].op, resolve_repl);
                }
                if let Some(Term::CondBr(ref mut cv, ..)) = self.blocks[b].term {
                    *cv = resolve_repl(*cv);
                }
            }
            let mut live_uses = vec![0u32; self.insts.len()];
            for &b in &tree.order {
                for &id in self.blocks[b].phis.iter().chain(&self.blocks[b].body) {
                    for_each_operand(&self.insts[id as usize].op, |v| {
                        if let V::Inst(u) = v {
                            live_uses[u as usize] += 1;
                        }
                    });
                }
                if let Some(Term::CondBr(V::Inst(u), ..)) = self.blocks[b].term {
                    live_uses[u as usize] += 1;
                }
            }
            for &b in &tree.order {
                self.blocks[b].body.retain(|&id| {
                    live_uses[id as usize] > 0
                        || !matches!(
                            self.insts[id as usize].op,
                            Op::Cmp(..) | Op::Bin(..) | Op::Select(..) | Op::Cast(..)
                        )
                });
            }
            live_uses.fill(0);
            for &b in &tree.order {
                for &id in self.blocks[b].phis.iter().chain(&self.blocks[b].body) {
                    for_each_operand(&self.insts[id as usize].op, |v| {
                        if let V::Inst(u) = v {
                            live_uses[u as usize] += 1;
                        }
                    });
                }
                if let Some(Term::CondBr(V::Inst(u), ..)) = self.blocks[b].term {
                    live_uses[u as usize] += 1;
                }
            }
            for &b in &tree.order {
                self.blocks[b].phis.retain(|&p| live_uses[p as usize] > 0);
            }
            any_changed = true;
        }
        if any_changed {
            self.nonfinite_cache = None;
        }
        any_changed
    }

    /// Adds a provably-zero loop-dependent scalar `zext(icmp eq (groupId + 0xFFFF0000),
    /// (waveReadLaneFirst(iter_phi) & 0xFFFF))` (guaranteed `0` since D3D12 `groupId < 65536`)
    /// so `amdxc64` keeps each cold load in its branch and folds the constant offset directly
    /// into `s_buffer_load ... offset:k` without `s_cselect` bloat.
    ///
    /// Pins each target using its innermost enclosing loop header with an `i32` PHI (when
    /// that inner loop owns `>= 8` targets) so inner-loop loads aren't hoisted to the inner
    /// preheader, and also pins single-block local spine bursts when latch-dominating spine
    /// blocks carry `>= 48` constant-offset scalar dwords (guaranteed to overflow 106 SGPRs).
    pub(super) fn prevent_cold_loop_licm(&mut self) -> bool {
        let n_blk = self.blocks.len();
        if n_blk < 32 || self.threads.is_none() {
            return false;
        }
        let Some(gid) = self.blocks[0].body.iter().copied().find(|&id| {
            matches!(
                &self.insts[id as usize].op,
                Op::Call(f, _) if self.funcs.get(*f as usize).is_some_and(|fn_| fn_.name == "dx.op.groupId.i32")
            )
        }) else {
            return false;
        };
        let tree = self.dominator_tree();
        let (tin, tout, _, _) = self.dfs_and_loop_depths(&tree);
        let dominates = |a: usize, b: usize| tin[a] != 0 && tin[a] <= tin[b] && tout[b] <= tout[a];
        let mut hdr_order: Vec<usize> = Vec::new();
        let mut by_hdr: HashMap<usize, (Vec<bool>, Vec<usize>)> = HashMap::new();
        for &latch in &tree.order {
            for &h in successors(self.blocks[latch].term).iter() {
                if h == 0 || !dominates(h, latch) {
                    continue;
                }
                let (entry, latches) = by_hdr.entry(h).or_insert_with(|| {
                    hdr_order.push(h);
                    (vec![false; n_blk], Vec::new())
                });
                if !latches.contains(&latch) {
                    latches.push(latch);
                }
                entry[h] = true;
                let mut w = Vec::new();
                if latch != h && !entry[latch] {
                    entry[latch] = true;
                    w.push(latch);
                }
                while let Some(cur) = w.pop() {
                    for &p in &tree.preds[cur] {
                        if !entry[p] && dominates(h, p) {
                            entry[p] = true;
                            w.push(p);
                        }
                    }
                }
            }
        }
        if hdr_order.is_empty() {
            return false;
        }

        // Precompute per-instruction definition block and whether any use escapes
        // its defining block (through `Extract` / `Bitcast` chains) for local-spine pinning.
        let n_inst = self.insts.len();
        let mut inst_blk: Vec<Option<usize>> = vec![None; n_inst];
        for &b in &tree.order {
            for &p in &self.blocks[b].phis {
                inst_blk[p as usize] = Some(b);
            }
            for &id in &self.blocks[b].body {
                inst_blk[id as usize] = Some(b);
            }
        }
        let mut used_outside_blk = vec![false; n_inst];
        let mut local_extract_users: HashMap<u32, Vec<u32>> = HashMap::new();
        let mut local_bitcast_users: HashMap<u32, Vec<u32>> = HashMap::new();
        for &b in &tree.order {
            for &p in &self.blocks[b].phis {
                if let Op::Phi(ref inc) = self.insts[p as usize].op {
                    for &(v, _) in inc {
                        if let V::Inst(u) = v {
                            used_outside_blk[u as usize] = true;
                        }
                    }
                }
            }
            for &id in &self.blocks[b].body {
                for_each_operand(&self.insts[id as usize].op, |v| {
                    if let V::Inst(u) = v && inst_blk[u as usize] != Some(b) {
                        used_outside_blk[u as usize] = true;
                    }
                });
                match self.insts[id as usize].op {
                    Op::Extract(V::Inst(u), _) if inst_blk[u as usize] == Some(b) => {
                        local_extract_users.entry(u).or_default().push(id);
                    }
                    Op::Cast(Cast::Bitcast, V::Inst(u)) if inst_blk[u as usize] == Some(b) => {
                        local_bitcast_users.entry(u).or_default().push(id);
                    }
                    _ => {}
                }
            }
            if let Some(Term::CondBr(V::Inst(u), ..)) = self.blocks[b].term
                && inst_blk[u as usize] != Some(b)
            {
                used_outside_blk[u as usize] = true;
            }
        }
        let is_load_local_to_blk = |id: u32| -> bool {
            if used_outside_blk[id as usize] {
                return false;
            }
            if let Some(exts) = local_extract_users.get(&id) {
                for &ex in exts {
                    if used_outside_blk[ex as usize] {
                        return false;
                    }
                    if let Some(bcs) = local_bitcast_users.get(&ex) {
                        for &bc in bcs {
                            if used_outside_blk[bc as usize] {
                                return false;
                            }
                        }
                    }
                }
            }
            true
        };

        let mut hdr_iter_phi: HashMap<usize, u32> = HashMap::new();
        for &h in &hdr_order {
            if let Some(p) = self.blocks[h]
                .phis
                .iter()
                .copied()
                .find(|&p| self.int_bits(self.insts[p as usize].ty) == Some(32))
            {
                hdr_iter_phi.insert(h, p);
            }
        }

        let global_uni = self.wave_uniform_set();
        let i32_ty = self.int(32);
        let i1_ty = self.int(1);
        let mut gid_hi: Option<V> = None;
        let mut rlf_fn: Option<u32> = None;
        let mut s_zero_for_hdr: HashMap<usize, u32> = HashMap::new();
        let mut touched_loads: HashSet<u32> = HashSet::new();
        let mut changed = false;

        // Sort innermost-first so inner qualifying loops (`>= 32` blks, `>= 24` uniq)
        // pin their own loads directly with their own header's `s_zero`.
        hdr_order.sort_by_key(|&h| std::cmp::Reverse(tin[h]));
        for h in hdr_order.clone() {
            let Some(&_) = hdr_iter_phi.get(&h) else {
                continue;
            };
            let (in_loop, latches) = &by_hdr[&h];
            let loop_blks = in_loop.iter().filter(|&&x| x).count();
            if loop_blks < 32 {
                continue;
            }
            let mut uniq: HashSet<(V, u64, V)> = HashSet::new();
            let mut targets: Vec<(usize, u32, V)> = Vec::new();
            let mut spine_dw_by_key: HashMap<(V, u64, V), u32> = HashMap::new();
            let mut spine_local_cands: Vec<(usize, u32, V)> = Vec::new();
            for (b, &inside) in in_loop.iter().enumerate() {
                if !inside || b == h {
                    continue;
                }
                let is_spine = latches.iter().all(|&l| dominates(b, l));
                for &id in &self.blocks[b].body {
                    if touched_loads.contains(&id) {
                        continue;
                    }
                    let Op::Call(f, args) = &self.insts[id as usize].op else {
                        continue;
                    };
                    let Some(func) = self.funcs.get(*f as usize) else {
                        continue;
                    };
                    if !func.name.starts_with("dx.op.rawBufferLoad.") {
                        continue;
                    }
                    if self.raw_srv_key(id, 0).is_none() {
                        continue;
                    }
                    let (Some(&hdl), Some(&idx_v)) = (args.get(1), args.get(2)) else {
                        continue;
                    };
                    let Some((32, k)) = self.int_k(idx_v) else {
                        continue;
                    };
                    let elem = args.get(3).copied().unwrap_or(V::Const(0));
                    if is_spine {
                        let dw = args
                            .get(4)
                            .and_then(|&m| self.int_k(m))
                            .map_or(4, |(_, m)| (m & 0xF).count_ones().max(1));
                        let entry = spine_dw_by_key.entry((hdl, k, elem)).or_insert(0);
                        if dw > *entry {
                            *entry = dw;
                        }
                        if is_load_local_to_blk(id) {
                            spine_local_cands.push((b, id, idx_v));
                        }
                    } else {
                        uniq.insert((hdl, k, elem));
                        targets.push((b, id, idx_v));
                    }
                }
            }
            if uniq.len() < 24 {
                continue;
            }
            let spine_dwords: u32 = spine_dw_by_key.values().sum();
            if spine_dwords >= 48 {
                targets.extend(spine_local_cands);
            }

            // Route each target to its innermost enclosing loop `h_in` with an `i32`
            // header PHI whenever `h_in` owns `>= 8` targets (prevents AMD LLVM LICM
            // from hoisting inner-loop pinned loads into the inner preheader).
            let mut cand_pin_hdr: Vec<usize> = Vec::with_capacity(targets.len());
            let mut inner_counts: HashMap<usize, usize> = HashMap::new();
            for &(b, _, _) in &targets {
                let mut best_h = h;
                for &oh in &hdr_order {
                    if oh == h || !hdr_iter_phi.contains_key(&oh) {
                        continue;
                    }
                    if by_hdr[&oh].0[b] && tin[oh] > tin[best_h] {
                        best_h = oh;
                    }
                }
                cand_pin_hdr.push(best_h);
                if best_h != h {
                    *inner_counts.entry(best_h).or_insert(0) += 1;
                }
            }

            // Emit/reuse `s_zero` in every required header FIRST so `s_zero` always
            // precedes `add_id` even if a target load resides in `h_pin` itself.
            let mut target_s_zeros: Vec<(usize, u32, V, u32)> = Vec::with_capacity(targets.len());
            for ((b, id, idx_v), best_h) in targets.into_iter().zip(cand_pin_hdr) {
                let h_pin = if best_h != h && inner_counts.get(&best_h).copied().unwrap_or(0) >= 8 {
                    best_h
                } else {
                    h
                };
                let s_zero = if let Some(&sz) = s_zero_for_hdr.get(&h_pin) {
                    sz
                } else {
                    let iter_phi = hdr_iter_phi[&h_pin];
                    let gid_hi_v = *gid_hi.get_or_insert_with(|| {
                        let k_hi = self.i32(0xFFFF_0000);
                        let gid_add = self.insts.len() as u32;
                        self.insts.push(Inst {
                            ty: i32_ty,
                            op: Op::Bin(Bin::Add, V::Inst(gid), k_hi),
                            flags: 0,
                            precise: false,
                        });
                        self.blocks[0].body.push(gid_add);
                        V::Inst(gid_add)
                    });
                    let mask16 = self.i32(0xFFFF);
                    let mut hdr_prefix = Vec::with_capacity(5);
                    let u_iter = if (iter_phi as usize) < global_uni.len() && global_uni[iter_phi as usize] {
                        V::Inst(iter_phi)
                    } else {
                        let f_id = *rlf_fn.get_or_insert_with(|| {
                            let fty = self.func_ty(i32_ty, vec![i32_ty, i32_ty]);
                            let V::Func(fid) = self.function(
                                "dx.op.waveReadLaneFirst.i32",
                                fty,
                                Some(Attr::ReadNone),
                                false,
                            ) else {
                                unreachable!()
                            };
                            fid
                        });
                        let op118 = self.i32(118);
                        let uid = self.insts.len() as u32;
                        self.insts.push(Inst {
                            ty: i32_ty,
                            op: Op::Call(f_id, vec![op118, V::Inst(iter_phi)]),
                            flags: 0,
                            precise: false,
                        });
                        hdr_prefix.push(uid);
                        V::Inst(uid)
                    };
                    let iter_lo = self.insts.len() as u32;
                    self.insts.push(Inst {
                        ty: i32_ty,
                        op: Op::Bin(Bin::And, u_iter, mask16),
                        flags: 0,
                        precise: false,
                    });
                    hdr_prefix.push(iter_lo);
                    let never = self.insts.len() as u32;
                    self.insts.push(Inst {
                        ty: i1_ty,
                        op: Op::Cmp(pred::EQ, gid_hi_v, V::Inst(iter_lo)),
                        flags: 0,
                        precise: false,
                    });
                    hdr_prefix.push(never);
                    let mask = self.insts.len() as u32;
                    self.insts.push(Inst {
                        ty: i32_ty,
                        op: Op::Cast(Cast::SExt, V::Inst(never)),
                        flags: 0,
                        precise: false,
                    });
                    hdr_prefix.push(mask);
                    let sz = self.insts.len() as u32;
                    self.insts.push(Inst {
                        ty: i32_ty,
                        op: Op::Bin(Bin::And, V::Inst(mask), u_iter),
                        flags: 0,
                        precise: false,
                    });
                    hdr_prefix.push(sz);
                    let old_hdr = std::mem::take(&mut self.blocks[h_pin].body);
                    hdr_prefix.extend(old_hdr);
                    self.blocks[h_pin].body = hdr_prefix;
                    s_zero_for_hdr.insert(h_pin, sz);
                    sz
                };
                target_s_zeros.push((b, id, idx_v, s_zero));
            }

            let mut by_blk: HashMap<usize, Vec<(u32, V, u32)>> = HashMap::new();
            for (b, id, idx_v, s_zero) in target_s_zeros {
                touched_loads.insert(id);
                by_blk.entry(b).or_default().push((id, idx_v, s_zero));
            }
            for (b, loads) in by_blk {
                let mut add_before: HashMap<u32, u32> = HashMap::with_capacity(loads.len());
                for (id, idx_v, s_zero) in loads {
                    let add_id = self.insts.len() as u32;
                    self.insts.push(Inst {
                        ty: i32_ty,
                        op: Op::Bin(Bin::Add, V::Inst(s_zero), idx_v),
                        flags: 0,
                        precise: false,
                    });
                    if let Op::Call(_, ref mut args) = self.insts[id as usize].op {
                        args[2] = V::Inst(add_id);
                    }
                    add_before.insert(id, add_id);
                }
                let old_body = std::mem::take(&mut self.blocks[b].body);
                let mut new_body = Vec::with_capacity(old_body.len() + add_before.len());
                for id in old_body {
                    if let Some(aid) = add_before.remove(&id) {
                        new_body.push(aid);
                    }
                    new_body.push(id);
                }
                self.blocks[b].body = new_body;
            }
            changed = true;
        }
        changed
    }

    /// Rank #4A (`DOM_LOADS`): Hoists an anticipable post-dominating read-only
    /// `dx.op.rawBufferLoad.*` from a strict 2-arm diamond merge `M`
    /// (`P -> {A, B} -> M`, `preds[A] == [P]`, `preds[B] == [P]`,
    /// `preds[M].len() == 2`, zero intervening global buffer writes, barriers,
    /// or discards) up to `P` whenever arm `A` or `B` already performs a subset
    /// `rawBufferLoad` with identical `(func, handle, index, offset)` and
    /// `(mask_sub & mask_wide) == mask_sub` (eliminating duplicate meshlet
    /// header loads on direct draws with zero speculative reads).
    pub(super) fn hoist_anticipable_diamond_raw_loads(&mut self) -> bool {
        let n = self.blocks.len();
        if n < 4 {
            return false;
        }
        let tree = self.dominator_tree();
        let effects = self.effects();
        let mut def_block = vec![usize::MAX; self.insts.len()];
        let mut has_status_extract = vec![false; self.insts.len()];
        for &b in &tree.order {
            for &p in &self.blocks[b].phis {
                def_block[p as usize] = b;
            }
            for &id in &self.blocks[b].body {
                def_block[id as usize] = b;
                if let Op::Extract(V::Inst(src), lane) = self.insts[id as usize].op
                    && lane >= 4
                {
                    has_status_extract[src as usize] = true;
                }
            }
        }

        let blocks_hoist = |id: u32| -> bool {
            if self.is_global_buffer_write(&effects, id) {
                return true;
            }
            if let Op::Call(f, _) = &self.insts[id as usize].op {
                let name = self.funcs[*f as usize].name.as_str();
                let short = name.strip_prefix("dx.op.").unwrap_or(name);
                if short == "barrier" || short.starts_with("discard") {
                    return true;
                }
            }
            false
        };

        // Match read-only raw/structured buffer SRV `dx.op.rawBufferLoad.*` (kind 11 or 12).
        let match_raw_srv = |id: u32| -> Option<(u32, Ty, V, V, V, u64, u64)> {
            let Op::Call(f, args) = &self.insts[id as usize].op else {
                return None;
            };
            if !self.funcs[*f as usize]
                .name
                .starts_with("dx.op.rawBufferLoad.")
                || args.len() < 6
            {
                return None;
            }
            let V::Inst(handle) = args[1] else {
                return None;
            };
            let Op::Call(annotate, a) = &self.insts[handle as usize].op else {
                return None;
            };
            if self.funcs[*annotate as usize].name != "dx.op.annotateHandle" {
                return None;
            }
            let V::Const(props) = *a.get(2)? else {
                return None;
            };
            let Const::Aggregate(words) = &self.consts[props as usize].1 else {
                return None;
            };
            let kind = self.int_k(V::Const(*words.first()?))?;
            if !matches!(kind, (32, 11 | 12)) {
                return None;
            }
            let (_, mask_v) = self.int_k(args[4])?;
            let (_, align_v) = self.int_k(args[5])?;
            Some((
                *f,
                self.insts[id as usize].ty,
                args[1],
                args[2],
                args[3],
                mask_v,
                align_v,
            ))
        };

        let mut repl: HashMap<u32, V> = HashMap::new();
        let mut to_hoist: Vec<(usize, usize, u32)> = Vec::new(); // (from_m, to_p, mload)
        let mut remove_arm: HashSet<u32> = HashSet::new();
        let mut touched_blks: HashSet<usize> = HashSet::new();

        for &p in &tree.order {
            let Some(Term::CondBr(_, a, b)) = self.blocks[p].term else {
                continue;
            };
            if a == b || a == p || b == p {
                continue;
            }
            if tree.preds[a].as_slice() != [p] || tree.preds[b].as_slice() != [p] {
                continue;
            }
            let (Some(Term::Br(m1)), Some(Term::Br(m2))) =
                (self.blocks[a].term, self.blocks[b].term)
            else {
                continue;
            };
            if m1 != m2 || m1 == p || m1 == a || m1 == b || tree.preds[m1].len() != 2 {
                continue;
            }
            let m = m1;
            if touched_blks.contains(&p)
                || touched_blks.contains(&a)
                || touched_blks.contains(&b)
                || touched_blks.contains(&m)
            {
                continue;
            }
            if self.blocks[a].body.iter().any(|&id| blocks_hoist(id))
                || self.blocks[b].body.iter().any(|&id| blocks_hoist(id))
            {
                continue;
            }
            let mut hoisted_any = false;
            for &mload in &self.blocks[m].body {
                if blocks_hoist(mload) {
                    break;
                }
                let Some((fm, tym, hdlm, idxm, offm, maskm, alignm)) = match_raw_srv(mload) else {
                    continue;
                };
                // All operands of `mload` must dominate `p`.
                let mut ops_dom = true;
                for_each_operand(&self.insts[mload as usize].op, |v| {
                    if let V::Inst(d) = v {
                        let db = def_block[d as usize];
                        if db >= n || !Self::dominates(&tree.idom, db, p) {
                            ops_dom = false;
                        }
                    }
                });
                if !ops_dom {
                    continue;
                }
                // Find any subset `rawBufferLoad` in `a` or `b`.
                let mut matching_subs = Vec::new();
                for &arm in &[a, b] {
                    for &sload in &self.blocks[arm].body {
                        if remove_arm.contains(&sload) || has_status_extract[sload as usize] {
                            continue;
                        }
                        if let Some((fs, tys, hdls, idxs, offs, masks, aligns)) =
                            match_raw_srv(sload)
                            && fs == fm
                            && tys == tym
                            && hdls == hdlm
                            && idxs == idxm
                            && offs == offm
                            && (masks & maskm) == masks
                            && aligns <= alignm
                        {
                            matching_subs.push(sload);
                        }
                    }
                }
                if matching_subs.is_empty() {
                    continue;
                }
                for sload in matching_subs {
                    repl.insert(sload, V::Inst(mload));
                    remove_arm.insert(sload);
                }
                to_hoist.push((m, p, mload));
                def_block[mload as usize] = p;
                hoisted_any = true;
            }
            if hoisted_any {
                touched_blks.insert(p);
                touched_blks.insert(a);
                touched_blks.insert(b);
                touched_blks.insert(m);
            }
        }

        if to_hoist.is_empty() {
            return false;
        }
        let moved_from_m: HashSet<u32> = to_hoist.iter().map(|&(_, _, mload)| mload).collect();
        for blk in &mut self.blocks {
            blk.body
                .retain(|id| !remove_arm.contains(id) && !moved_from_m.contains(id));
        }
        for &(_, p, mload) in &to_hoist {
            self.blocks[p].body.push(mload);
        }
        let (blocks, insts) = (&self.blocks, &mut self.insts);
        for blk in blocks {
            for &id in blk.phis.iter().chain(&blk.body) {
                map_operands(&mut insts[id as usize].op, |v| match v {
                    V::Inst(s) => repl.get(&s).copied().unwrap_or(v),
                    _ => v,
                });
            }
        }
        true
    }

    /// True if `v` can never produce `±inf` (only finite or `NaN`).
    pub(super) fn non_inf_data(&self, v: V, nf: &[bool], mi: &[bool]) -> bool {
        if self.finite_data(v, nf) {
            return true;
        }
        match v {
            V::Inst(i) => !mi.get(i as usize).copied().unwrap_or(true),
            V::Const(c) => {
                if let Some(k) = self.float_k(v) {
                    return !k.is_infinite();
                }
                if let Const::Half(bits) = self.consts[c as usize].1 {
                    return (bits & 0x7FFF) != 0x7C00;
                }
                self.int_k(v)
                    .is_some_and(|(bits, x)| bits != 32 || !f32::from_bits(x as u32).is_infinite())
            }
            _ => false,
        }
    }

    /// True if `a * b` is a plain normalisation `c * Rsqrt(sum_of_squares)` where
    /// every squared component comes from IEEE binary16 (`fpext half` or
    /// `LegacyF16ToF32`). Since every non-zero finite `half` has magnitude in
    /// `[2^-24, 65504]`, its square `>= 2^-48` never underflows `f32`, so the
    /// product is either in `[-1.0, 1.0]` or `NaN` (`0 * +inf`), never `±inf`.
    fn is_half_norm_product(&self, a: V, b: V, nf: &[bool]) -> bool {
        let rsqrt_arg = |v: V| -> Option<V> {
            let V::Inst(i) = self.strip_sign(v) else { return None };
            match &self.insts[i as usize].op {
                Op::Call(_, args) if args.len() == 2 && self.int_k(args[0]) == Some((32, 25)) => {
                    Some(args[1])
                }
                _ => None,
            }
        };
        let (dot, c) = if let Some(d) = rsqrt_arg(a) {
            (d, b)
        } else if let Some(d) = rsqrt_arg(b) {
            (d, a)
        } else {
            return false;
        };
        let mut squares = Vec::new();
        if !self.sum_of_squares(dot, nf, &mut squares, 8)
            || squares.is_empty()
            || squares.len() > 16
            || (!squares.contains(&self.strip(c)) && !squares.contains(&self.strip_sign(c)))
        {
            return false;
        }
        squares.iter().all(|&sq| {
            let V::Inst(si) = self.strip_sign(sq) else { return false };
            match &self.insts[si as usize].op {
                Op::Cast(Cast::FpExt, h) => {
                    matches!(self.types[self.type_of(*h).0 as usize], TypeDef::Half)
                }
                Op::Call(_, args) => args.len() == 2 && self.int_k(args[0]) == Some((32, 131)),
                _ => false,
            }
        })
    }

    /// Monotone `may_be_inf` transfer function for [`Module::nonfinite_and_nan`]:
    /// distinguishes `{finite, NaN}` (`false`) from values that can be `±inf` (`true`).
    pub(super) fn may_be_inf(
        &self,
        i: usize,
        nf: &[bool],
        mn: &[bool],
        mi: &[bool],
        dom_fin: &[Vec<V>],
        blk: usize,
    ) -> bool {
        let inst = &self.insts[i];
        let float = matches!(self.types[inst.ty.0 as usize], TypeDef::Float);
        let half = matches!(self.types[inst.ty.0 as usize], TypeDef::Half);
        let local_fin: &[V] = dom_fin.get(blk).map_or(&[], Vec::as_slice);
        let no_inf = |x: V| {
            self.non_inf_data(x, nf, mi)
                || (!local_fin.is_empty() && local_fin.contains(&self.strip(x)))
        };
        match &inst.op {
            Op::Cast(Cast::Bitcast | Cast::FpExt, x) => !no_inf(*x),
            Op::Cast(Cast::FpTrunc, _) => true,
            Op::Cast(_, _) => false,
            Op::Bin(Bin::Add | Bin::Sub, a, b) if float || half => !no_inf(*a) || !no_inf(*b),
            Op::Bin(Bin::Mul, a, b) if float || half => {
                !(no_inf(*a) && no_inf(*b)) && !(float && self.is_half_norm_product(*a, *b, nf))
            }
            Op::Bin(_, _, _) if float || half => true,
            Op::Bin(Bin::And | Bin::Or | Bin::Xor, a, b) => {
                if self.f32_bits_finite(i) {
                    false
                } else {
                    match (self.int_k(*a), self.int_k(*b)) {
                        (_, Some(_)) => !no_inf(*a),
                        (Some(_), _) => !no_inf(*b),
                        _ => !no_inf(*a) || !no_inf(*b),
                    }
                }
            }
            Op::Bin(_, _, _) => false,
            Op::Select(c, a, b) => {
                let (na, nb) = (no_inf(*a), no_inf(*b));
                !((na && nb)
                    || (!na && nb && self.select_branch_guarded(*c, true, *a, nf, mn, mi))
                    || (na && !nb && self.select_branch_guarded(*c, false, *b, nf, mn, mi)))
            }
            Op::Phi(incoming) => {
                incoming.is_empty()
                    || incoming.iter().any(|&(x, from)| {
                        !self.non_inf_data(x, nf, mi)
                            && !dom_fin.get(from).is_some_and(|lf| lf.contains(&self.strip(x)))
                    })
            }
            Op::Extract(x, _) => {
                let read = match *x {
                    V::Inst(j) => matches!(
                        &self.insts[j as usize].op,
                        Op::Call(_, args)
                            if args.first().and_then(|a| self.int_k(*a)).is_some_and(|(_, code)| reads_data(code))
                    ),
                    _ => false,
                };
                float && !read
            }
            Op::Call(_, args) => {
                let Some((_, code)) = args.first().and_then(|a| self.int_k(*a)) else {
                    return true;
                };
                match (code, &args[1..]) {
                    (4 | 81 | 137 | 89 | 90 | 91 | 7, _) => false,
                    (114 | 115 | 116 | 117 | 118 | 119 | 121 | 122 | 123 | 125 | 126 | 130 | 131, [x, ..]) => {
                        !no_inf(*x)
                    }
                    // `Sqrt` of a finite-or-NaN operand never yields `±inf`.
                    (6 | 12 | 13 | 22 | 24 | 26..=29, [x]) => !no_inf(*x),
                    // `Exp2(x)` cannot overflow to `+inf` when `x <= 64.0` (`Exp2(-inf)=0`, `Exp2(NaN)=NaN`),
                    // including when `x` is guaranteed non-positive or NaN (e.g. `-k * (a² + b²)`).
                    (21, [x]) if float => {
                        !(self.ceiling(*x, nf).is_some_and(|hi| hi <= 64.0)
                            || self.exp_arg_bounded_above(*x, nf, mn, 8).is_some_and(|hi| hi <= 64.0)
                            || self.pow_exp_finite(*x, nf)
                            || self.nonpos_or_nan(*x, 6))
                    }
                    // `Log2(x)` cannot yield `±inf` when `!may_be_inf(x)` and `x >= 1e-30 > 0`.
                    (23, [x]) if float => {
                        !(no_inf(*x)
                            && (self.floor(*x, nf).is_some_and(|lo| lo >= 1e-30)
                                || self.non_nan_floor(*x, nf, mn, 6).is_some_and(|lo| lo >= 1e-30)))
                    }
                    // `Rsqrt(x)` yields `±inf` only at `x == ±0.0` (`Rsqrt(+inf)=0`, `Rsqrt(NaN)=NaN`).
                    (25, [x]) if float => {
                        !(self.floor(*x, nf).is_some_and(|lo| lo >= 1e-30)
                            || self.non_nan_floor(*x, nf, mn, 6).is_some_and(|lo| lo >= 1e-30)
                            || self.oct_decode_len_sq(*x, nf))
                    }
                    // `FMax(a, b)`: `!mi` if both `!mi`, or one is strictly finite and the other is upper-bounded.
                    (35, [a, b]) => {
                        let fin_upper = |x: V| {
                            self.ceiling(x, nf).is_some_and(|h| h.is_finite())
                                || self.exp_arg_bounded_above(x, nf, mn, 6).is_some_and(|h| h.is_finite())
                        };
                        !((no_inf(*a) && no_inf(*b))
                            || (self.finite_data(*b, nf) && fin_upper(*a))
                            || (self.finite_data(*a, nf) && fin_upper(*b)))
                    }
                    // `FMin(a, b)`: `!mi` if both `!mi`, or one is strictly finite and the other is lower-bounded.
                    (36, [a, b]) => {
                        let fin_lower = |x: V| {
                            self.floor(x, nf).is_some_and(|l| l.is_finite())
                                || self.non_nan_floor(x, nf, mn, 6).is_some_and(|l| l.is_finite())
                        };
                        !((no_inf(*a) && no_inf(*b))
                            || (self.finite_data(*b, nf) && fin_lower(*a))
                            || (self.finite_data(*a, nf) && fin_lower(*b)))
                    }
                    (46, [a, b, c]) => {
                        !(no_inf(*c)
                            && ((no_inf(*a) && no_inf(*b))
                                || (float && self.is_half_norm_product(*a, *b, nf))))
                    }
                    (54..=56 | 162, xs) => xs.iter().any(|&x| !no_inf(x)),
                    (83..=86, [x]) => !no_inf(*x),
                    _ => float || half,
                }
            }
            Op::Load(p) => {
                let mut cur = *p;
                for _ in 0..4 {
                    match cur {
                        V::Inst(j) => match &self.insts[j as usize].op {
                            Op::Gep(_, base, _) | Op::Cast(Cast::Bitcast, base) => cur = *base,
                            _ => break,
                        },
                        _ => break,
                    }
                }
                match cur {
                    V::Global(g) => self
                        .globals
                        .get(g as usize)
                        .is_none_or(|gl| !(gl.space == 3 || (gl.init.is_some() && !gl.writable))),
                    _ => true,
                }
            }
            _ => true,
        }
    }

    /// Back-propagates proven strict finiteness into operands of IEEE-754 ops
    /// whose output is non-finite whenever any operand is non-finite (`FMad`,
    /// plain `Add`/`Sub`/`Mul`, `FAbs`, `Sin`/`Cos`/`Frc`, `Log2`, `Sqrt`,
    /// `Round*`). Never crosses `Exp2`/`Rsqrt`/`Saturate`/`FMin`/`FMax`/legacy.
    pub(super) fn propagate_proven_finite(&self, v: V, out: &mut Vec<V>, depth: u32) {
        let sv = self.strip(v);
        let V::Inst(i) = sv else { return };
        if !out.contains(&sv) {
            out.push(sv);
        }
        let Some(depth) = depth.checked_sub(1) else { return };
        let inst = &self.insts[i as usize];
        let float = matches!(self.types[inst.ty.0 as usize], TypeDef::Float | TypeDef::Half);
        match &inst.op {
            Op::Bin(Bin::Add | Bin::Sub | Bin::Mul, a, b) if float => {
                self.propagate_proven_finite(*a, out, depth);
                self.propagate_proven_finite(*b, out, depth);
            }
            Op::Call(_, args) => {
                let Some((_, code)) = args.first().and_then(|a| self.int_k(*a)) else {
                    return;
                };
                match (code, &args[1..]) {
                    (46, [a, b, c]) => {
                        self.propagate_proven_finite(*a, out, depth);
                        self.propagate_proven_finite(*b, out, depth);
                        self.propagate_proven_finite(*c, out, depth);
                    }
                    (6 | 12 | 13 | 22 | 23 | 24 | 26..=29, [x]) => {
                        self.propagate_proven_finite(*x, out, depth);
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    /// Whether 32-bit integer instruction `i` has at least one IEEE-754 f32
    /// exponent bit (`0x7F80_0000`) guaranteed to be 0, so reinterpreting its
    /// bits as `f32` can never produce `±inf` or `NaN`.
    pub(super) fn f32_bits_finite(&self, i: usize) -> bool {
        if self.int_bits(self.insts[i].ty) != Some(32) {
            return false;
        }
        (self.known_zero_u32(V::Inst(i as u32), 4) & 0x7F80_0000) != 0
    }

    fn known_zero_u32(&self, v: V, depth: u32) -> u32 {
        if let Some((32, k)) = self.int_k(v) {
            return !(k as u32);
        }
        let Some(depth) = depth.checked_sub(1) else {
            return 0;
        };
        let V::Inst(i) = v else {
            return 0;
        };
        match self.insts[i as usize].op {
            Op::Bin(Bin::And, a, b) => {
                self.known_zero_u32(a, depth) | self.known_zero_u32(b, depth)
            }
            Op::Bin(Bin::Or, a, b) => {
                self.known_zero_u32(a, depth) & self.known_zero_u32(b, depth)
            }
            Op::Bin(Bin::LShr, a, b) => match self.int_k(b) {
                Some((32, s)) if s > 0 && s < 32 => {
                    let s = s as u32;
                    (self.known_zero_u32(a, depth) >> s) | !((1u32 << (32 - s)) - 1)
                }
                _ => 0,
            },
            Op::Bin(Bin::Shl, a, b) => match self.int_k(b) {
                Some((32, s)) if s > 0 && s < 32 => {
                    let s = s as u32;
                    (self.known_zero_u32(a, depth) << s) | ((1u32 << s) - 1)
                }
                _ => 0,
            },
            Op::Cast(Cast::ZExt, a) => {
                let ty = match a {
                    V::Inst(j) => Some(self.insts[j as usize].ty),
                    V::Const(c) => Some(self.consts[c as usize].0),
                    _ => None,
                };
                match ty.and_then(|t| self.int_bits(t)) {
                    Some(bits) if bits < 32 => !((1u32 << bits) - 1),
                    _ => 0,
                }
            }
            _ => 0,
        }
    }

    /// Whether float value `v` is guaranteed `>= 0.0` whenever it is not NaN
    /// (allowing `+inf` and `NaN`, never `< 0.0` / `-inf`).
    fn nonneg_or_nan(&self, v: V, depth: u32) -> bool {
        if let Some(k) = self.float_k(v) {
            return k.is_nan() || k >= 0.0;
        }
        let Some(depth) = depth.checked_sub(1) else {
            return false;
        };
        let V::Inst(i) = self.strip(v) else {
            return false;
        };
        let inst = &self.insts[i as usize];
        let float = matches!(self.types[inst.ty.0 as usize], TypeDef::Float | TypeDef::Half);
        match &inst.op {
            Op::Cast(Cast::Bitcast | Cast::FpExt, x) => self.nonneg_or_nan(*x, depth),
            Op::Bin(Bin::Add, a, b) if float => {
                self.nonneg_or_nan(*a, depth) && self.nonneg_or_nan(*b, depth)
            }
            Op::Bin(Bin::Mul, a, b) if float => {
                self.strip_sign(*a) == self.strip_sign(*b)
                    || (self.nonneg_or_nan(*a, depth) && self.nonneg_or_nan(*b, depth))
            }
            Op::Select(_, a, b) if float => {
                self.nonneg_or_nan(*a, depth) && self.nonneg_or_nan(*b, depth)
            }
            Op::Call(_, args) => {
                let Some((_, code)) = args.first().and_then(|a| self.int_k(*a)) else {
                    return false;
                };
                match (code, &args[1..]) {
                    // `FAbs`, `Saturate`, `Exp2`, `Sqrt`, `Rsqrt` are always `>= 0.0` or NaN.
                    (6 | 7 | 21 | 24 | 25, [_]) => true,
                    (35 | 36, [a, b]) => {
                        self.nonneg_or_nan(*a, depth) && self.nonneg_or_nan(*b, depth)
                    }
                    (46, [a, b, c]) => {
                        self.nonneg_or_nan(*c, depth)
                            && (self.strip_sign(*a) == self.strip_sign(*b)
                                || (self.nonneg_or_nan(*a, depth)
                                    && self.nonneg_or_nan(*b, depth)))
                    }
                    _ => false,
                }
            }
            _ => false,
        }
    }

    /// Whether float value `v` is guaranteed `<= 0.0` whenever it is not NaN
    /// (allowing `-inf` and `NaN`, never `> 0.0` / `+inf`). Safe for proving
    /// `!may_be_inf(Exp2(v))` since `Exp2(-inf) == 0.0` and `Exp2(NaN) == NaN`.
    pub(super) fn nonpos_or_nan(&self, v: V, depth: u32) -> bool {
        if let Some(k) = self.float_k(v) {
            return k.is_nan() || k <= 0.0;
        }
        let Some(depth) = depth.checked_sub(1) else {
            return false;
        };
        let V::Inst(i) = self.strip(v) else {
            return false;
        };
        let inst = &self.insts[i as usize];
        let float = matches!(self.types[inst.ty.0 as usize], TypeDef::Float | TypeDef::Half);
        match &inst.op {
            Op::Cast(Cast::Bitcast | Cast::FpExt, x) => self.nonpos_or_nan(*x, depth),
            Op::Bin(Bin::Sub, a, b) if float => {
                self.nonpos_or_nan(*a, depth) && self.nonneg_or_nan(*b, depth)
            }
            Op::Bin(Bin::Add, a, b) if float => {
                self.nonpos_or_nan(*a, depth) && self.nonpos_or_nan(*b, depth)
            }
            Op::Bin(Bin::Mul, a, b) if float => {
                (self.nonpos_or_nan(*a, depth) && self.nonneg_or_nan(*b, depth))
                    || (self.nonneg_or_nan(*a, depth) && self.nonpos_or_nan(*b, depth))
            }
            Op::Select(_, a, b) if float => {
                self.nonpos_or_nan(*a, depth) && self.nonpos_or_nan(*b, depth)
            }
            _ => false,
        }
    }

    /// Returns the stripped float instruction proven `!= 0.0` (so `fcmp oeq x, 0.0`
    /// is always `false`) when float comparison `(eff_p, a, b)` holds.
    pub(super) fn cmp_proves_nonzero_f(&self, eff_p: u8, a: V, b: V) -> Option<V> {
        let (var, k, p_norm) = if let Some(k) = self.float_k(b) {
            (a, k, eff_p)
        } else {
            let k = self.float_k(a)?;
            let sw = (eff_p & 9) | ((eff_p & 2) << 1) | ((eff_p & 4) >> 1);
            (b, k, sw)
        };
        if !k.is_finite() {
            return None;
        }
        let gt = (p_norm & 2) != 0;
        let lt = (p_norm & 4) != 0;
        let eq = (p_norm & 1) != 0;
        // `fcmp oeq var, 0.0` is false even for NaN/inf; only check if `0.0`
        // itself would satisfy `p_norm(0.0, k)`.
        let zero_fits = (gt && 0.0 > k) || (lt && 0.0 < k) || (eq && k == 0.0);
        if zero_fits {
            return None;
        }
        let sv = self.strip(var);
        matches!(sv, V::Inst(_)).then_some(sv)
    }

    /// Collects all values proven strictly finite by a conjunction of float
    /// comparisons `cmps`: single-cmp sandwiches, ordered-cmp + `!may_be_inf`
    /// elimination, and two-sided multi-conjunct sandwiches (`lo <= y && y <= hi`).
    pub(super) fn cmps_prove_finite(
        &self,
        cmps: &[(u8, V, V)],
        nf: &[bool],
        mn: &[bool],
        mi: &[bool],
        out: &mut Vec<V>,
    ) {
        for &(eff_p, a, b) in cmps {
            self.dom_cmp_proves_finite(eff_p, a, b, nf, mn, out);
            if (eff_p & 8) == 0 {
                if self.non_inf_data(a, nf, mi) {
                    self.propagate_proven_finite(a, out, 3);
                }
                if self.non_inf_data(b, nf, mi) {
                    self.propagate_proven_finite(b, out, 3);
                }
            }
        }
        if cmps.len() >= 2 {
            let mut bounds: Vec<(V, bool, bool)> = Vec::new();
            let mut mark = |v: V, lo: bool, hi: bool| {
                let sv = self.strip(v);
                if !matches!(sv, V::Inst(_)) {
                    return;
                }
                if let Some(slot) = bounds.iter_mut().find(|(x, _, _)| *x == sv) {
                    slot.1 |= lo;
                    slot.2 |= hi;
                } else {
                    bounds.push((sv, lo, hi));
                }
            };
            for &(eff_p, a, b) in cmps {
                let ordered = (eff_p & 8) == 0
                    || (self.non_nan_data(a, nf, mn) && self.non_nan_data(b, nf, mn));
                if !ordered {
                    continue;
                }
                let gt = (eff_p & 2) != 0;
                let lt = (eff_p & 4) != 0;
                let eq = (eff_p & 1) != 0;
                if gt && !lt {
                    if self.has_finite_lower(b, nf, mn, 12) {
                        mark(a, true, false);
                    }
                    if self.has_finite_upper(a, nf, mn, 12) {
                        mark(b, false, true);
                    }
                } else if lt && !gt {
                    if self.has_finite_lower(a, nf, mn, 12) {
                        mark(b, true, false);
                    }
                    if self.has_finite_upper(b, nf, mn, 12) {
                        mark(a, false, true);
                    }
                } else if eq && !gt && !lt {
                    if self.has_finite_lower(b, nf, mn, 12) {
                        mark(a, true, false);
                    }
                    if self.has_finite_upper(b, nf, mn, 12) {
                        mark(a, false, true);
                    }
                    if self.has_finite_lower(a, nf, mn, 12) {
                        mark(b, true, false);
                    }
                    if self.has_finite_upper(a, nf, mn, 12) {
                        mark(b, false, true);
                    }
                }
            }
            for (v, has_lo, has_hi) in bounds {
                if has_lo && has_hi {
                    self.propagate_proven_finite(v, out, 3);
                }
            }
        }
    }

    pub(super) fn has_finite_lower_in(
        &self,
        v: V,
        nf: &[bool],
        mn: &[bool],
        depth: u32,
        budget: &mut u32,
        stack: &mut Vec<u32>,
    ) -> bool {
        if self.finite_data(v, nf) || self.non_nan_floor(v, nf, mn, 4).is_some() {
            return true;
        }
        let Some(depth) = depth.checked_sub(1) else { return false };
        if *budget == 0 {
            return false;
        }
        let V::Inst(i) = self.strip(v) else { return false };
        if stack.contains(&i) {
            return false;
        }
        *budget -= 1;
        stack.push(i);
        let ok = match &self.insts[i as usize].op {
            Op::Call(_, args) if args.len() == 3 && self.int_k(args[0]) == Some((32, 35)) => {
                self.finite_data(args[1], nf)
                    || self.finite_data(args[2], nf)
                    || self.has_finite_lower_in(args[1], nf, mn, depth, budget, stack)
                    || self.has_finite_lower_in(args[2], nf, mn, depth, budget, stack)
            }
            Op::Call(_, args) if args.len() == 3 && self.int_k(args[0]) == Some((32, 36)) => {
                self.has_finite_lower_in(args[1], nf, mn, depth, budget, stack)
                    && self.has_finite_lower_in(args[2], nf, mn, depth, budget, stack)
            }
            Op::Select(_, a, b) => {
                self.has_finite_lower_in(*a, nf, mn, depth, budget, stack)
                    && self.has_finite_lower_in(*b, nf, mn, depth, budget, stack)
            }
            Op::Phi(incoming) => {
                let mut any_base = false;
                let self_v = V::Inst(i);
                !incoming.is_empty()
                    && incoming.iter().all(|&(x, _)| {
                        let sx = self.strip(x);
                        let is_self_fmax = sx == self_v
                            || matches!(sx, V::Inst(xi) if matches!(
                                &self.insts[xi as usize].op,
                                Op::Call(_, args)
                                    if args.len() == 3
                                        && self.int_k(args[0]) == Some((32, 35))
                                        && (self.strip(args[1]) == self_v
                                            || self.strip(args[2]) == self_v)
                            ));
                        if is_self_fmax {
                            true
                        } else {
                            any_base = true;
                            self.has_finite_lower_in(x, nf, mn, depth, budget, stack)
                        }
                    })
                    && any_base
            }
            _ => false,
        };
        stack.pop();
        ok
    }

    pub(super) fn has_finite_upper_in(
        &self,
        v: V,
        nf: &[bool],
        mn: &[bool],
        depth: u32,
        budget: &mut u32,
        stack: &mut Vec<u32>,
    ) -> bool {
        if self.finite_data(v, nf) || self.exp_arg_bounded_above(v, nf, mn, 4).is_some() {
            return true;
        }
        let Some(depth) = depth.checked_sub(1) else { return false };
        if *budget == 0 {
            return false;
        }
        let V::Inst(i) = self.strip(v) else { return false };
        if stack.contains(&i) {
            return false;
        }
        *budget -= 1;
        stack.push(i);
        let ok = match &self.insts[i as usize].op {
            Op::Call(_, args) if args.len() == 3 && self.int_k(args[0]) == Some((32, 36)) => {
                self.finite_data(args[1], nf)
                    || self.finite_data(args[2], nf)
                    || self.has_finite_upper_in(args[1], nf, mn, depth, budget, stack)
                    || self.has_finite_upper_in(args[2], nf, mn, depth, budget, stack)
            }
            Op::Call(_, args) if args.len() == 3 && self.int_k(args[0]) == Some((32, 35)) => {
                self.has_finite_upper_in(args[1], nf, mn, depth, budget, stack)
                    && self.has_finite_upper_in(args[2], nf, mn, depth, budget, stack)
            }
            Op::Select(_, a, b) => {
                self.has_finite_upper_in(*a, nf, mn, depth, budget, stack)
                    && self.has_finite_upper_in(*b, nf, mn, depth, budget, stack)
            }
            Op::Phi(incoming) => {
                let mut any_base = false;
                let self_v = V::Inst(i);
                !incoming.is_empty()
                    && incoming.iter().all(|&(x, _)| {
                        let sx = self.strip(x);
                        let is_self_fmin = sx == self_v
                            || matches!(sx, V::Inst(xi) if matches!(
                                &self.insts[xi as usize].op,
                                Op::Call(_, args)
                                    if args.len() == 3
                                        && self.int_k(args[0]) == Some((32, 36))
                                        && (self.strip(args[1]) == self_v
                                            || self.strip(args[2]) == self_v)
                            ));
                        if is_self_fmin {
                            true
                        } else {
                            any_base = true;
                            self.has_finite_upper_in(x, nf, mn, depth, budget, stack)
                        }
                    })
                    && any_base
            }
            _ => false,
        };
        stack.pop();
        ok
    }

    /// True if IEEE-754 f32 value `v` can never be negative, including `-0.0`
    /// (so `k / v` for finite `k > 0` can never produce `-inf`).
    fn cannot_be_neg_or_neg_zero(&self, v: V, depth: u32) -> bool {
        if let Some(k) = self.float_k(v) {
            return !k.is_sign_negative() && !k.is_nan();
        }
        let Some(depth) = depth.checked_sub(1) else { return false };
        let V::Inst(i) = self.strip(v) else { return false };
        let inst = &self.insts[i as usize];
        let float = matches!(self.types[inst.ty.0 as usize], TypeDef::Float);
        match &inst.op {
            Op::Bin(Bin::Add, a, b) if float => {
                self.cannot_be_neg_or_neg_zero(*a, depth)
                    && self.cannot_be_neg_or_neg_zero(*b, depth)
            }
            Op::Bin(Bin::Mul, a, b) if float => {
                self.strip(*a) == self.strip(*b)
                    || (self.cannot_be_neg_or_neg_zero(*a, depth)
                        && self.cannot_be_neg_or_neg_zero(*b, depth))
            }
            Op::Select(_, a, b) if float => {
                self.cannot_be_neg_or_neg_zero(*a, depth)
                    && self.cannot_be_neg_or_neg_zero(*b, depth)
            }
            Op::Call(_, args) if float => {
                let Some((_, code)) = args.first().and_then(|a| self.int_k(*a)) else {
                    return false;
                };
                match (code, &args[1..]) {
                    // `FAbs` (`abs(-0.0) == +0.0`), `Saturate` (`sat(-0.0) == +0.0`), `Exp2` (always >= +0.0).
                    (6 | 7 | 21, [_]) => true,
                    (35, [a, b]) => {
                        self.float_k(*a).is_some_and(|k| k > 0.0 && k.is_finite())
                            || self.float_k(*b).is_some_and(|k| k > 0.0 && k.is_finite())
                            || (self.cannot_be_neg_or_neg_zero(*a, depth)
                                && self.cannot_be_neg_or_neg_zero(*b, depth))
                    }
                    (36, [a, b]) => {
                        self.cannot_be_neg_or_neg_zero(*a, depth)
                            && self.cannot_be_neg_or_neg_zero(*b, depth)
                    }
                    (46, [a, b, c]) => {
                        self.cannot_be_neg_or_neg_zero(*c, depth)
                            && (self.strip(*a) == self.strip(*b)
                                || (self.cannot_be_neg_or_neg_zero(*a, depth)
                                    && self.cannot_be_neg_or_neg_zero(*b, depth)))
                    }
                    _ => false,
                }
            }
            _ => false,
        }
    }

    /// True if `r` can never evaluate to `-inf` (either `!may_be_inf(r)`, or
    /// `r = k / d` with finite `k > 0` and `d` provably never negative / `-0.0`).
    fn cannot_be_neg_inf(&self, r: V, nf: &[bool], mi: &[bool]) -> bool {
        if self.non_inf_data(r, nf, mi) || self.cannot_be_neg_or_neg_zero(r, 6) {
            return true;
        }
        let V::Inst(ri) = self.strip(r) else { return false };
        match &self.insts[ri as usize].op {
            Op::Bin(Bin::SDiv | Bin::UDiv, num, den)
                if matches!(self.types[self.insts[ri as usize].ty.0 as usize], TypeDef::Float) =>
            {
                self.float_k(*num).is_some_and(|k| k > 0.0 && k.is_finite())
                    && self.cannot_be_neg_or_neg_zero(*den, 6)
            }
            _ => false,
        }
    }

    /// Strictly lossless `v51` select & compare cleanups:
    /// 1. `isinf_abs`: `select(IsInf(r), FAbs(r) / (r & 0x7fffffff), r) -> r` when
    ///    `r` cannot be `-inf` (note `IsInf(-0.0) == false`, `abs(+inf) == +inf`).
    /// 2. `same_cond_sel`: `select(c, t, f)` substitutes `select(c, a, b)` -> `a`
    ///    inside `t` (direct or single-use 1-op pure wrapper) and -> `b` inside `f`.
    /// 3. `sel01_to_icmp`: `icmp eq/ne (select c, k1, k2), k` -> `c` / `!c` / const.
    pub(super) fn simplify_v51_selects_and_cmps(&mut self) -> bool {
        let reached = self.reached();
        if self.finite_reads && self.nonfinite_cache.is_none() {
            self.nonfinite_cache = Some(self.nonfinite_and_nan());
        }
        let mut uses = vec![0u32; self.insts.len()];
        let mut is_phi = vec![false; self.insts.len()];
        for (b, blk) in self.blocks.iter().enumerate() {
            if !reached[b] {
                continue;
            }
            for &p in &blk.phis {
                is_phi[p as usize] = true;
            }
            for &id in blk.phis.iter().chain(&blk.body) {
                for_each_operand(&self.insts[id as usize].op, |v| {
                    if let V::Inst(u) = v {
                        uses[u as usize] += 1;
                    }
                });
            }
            if let Some(Term::CondBr(V::Inst(u), _, _)) = blk.term {
                uses[u as usize] += 1;
            }
        }

        let b_true = self.bool(true);
        let b_false = self.bool(false);
        let mut repl: Vec<Option<V>> = vec![None; self.insts.len()];
        let mut changed = false;

        let is_isinf_of = |m: &Self, cond: V| -> Option<(V, bool)> {
            let (base, inverted) = match m.bool_not(cond) {
                Some(inner) => (inner, true),
                None => (cond, false),
            };
            let V::Inst(ci) = base else { return None };
            let Op::Call(f, args) = &m.insts[ci as usize].op else { return None };
            if m.funcs
                .get(*f as usize)
                .is_some_and(|func| func.name == "dx.op.isSpecialFloat.f32")
                && args.len() >= 2
                && m.int_k(args[0]) == Some((32, 9))
            {
                Some((args[1], inverted))
            } else {
                None
            }
        };

        let is_abs_of = |m: &Self, v: V, r: V| -> bool {
            let V::Inst(vi) = m.strip(v) else { return false };
            match &m.insts[vi as usize].op {
                Op::Call(_, args) if args.len() == 2 && m.int_k(args[0]) == Some((32, 6)) => {
                    m.strip(args[1]) == m.strip(r)
                }
                Op::Bin(Bin::And, a, b) => match (m.int_k(*a), m.int_k(*b)) {
                    (None, Some((32, 0x7FFF_FFFF))) => m.strip(*a) == m.strip(r),
                    (Some((32, 0x7FFF_FFFF)), None) => m.strip(*b) == m.strip(r),
                    _ => false,
                },
                _ => false,
            }
        };

        let is_pure_single_op = |m: &Self, id: u32| -> bool {
            if is_phi[id as usize] || m.legacy.contains(&id) {
                return false;
            }
            match &m.insts[id as usize].op {
                Op::Cast(..) | Op::Select(..) => true,
                Op::Bin(op, ..) => {
                    let float = matches!(m.types[m.insts[id as usize].ty.0 as usize], TypeDef::Float | TypeDef::Half);
                    float || !matches!(op, Bin::SDiv | Bin::UDiv | Bin::URem)
                }
                Op::Cmp(..) => true,
                Op::Call(f, _) => {
                    m.funcs.get(*f as usize).is_some_and(|func| {
                        func.attr == Some(Attr::ReadNone)
                            && !func.name.starts_with("dx.op.deriv")
                    })
                }
                _ => false,
            }
        };

        let inner_sel_for_cond = |m: &Self, v: V, c: V, want_true: bool| -> Option<V> {
            let V::Inst(si) = v else { return None };
            if m.legacy.contains(&si) {
                return None;
            }
            let Op::Select(c2, a, b) = m.insts[si as usize].op else { return None };
            if c2 == c {
                Some(if want_true { a } else { b })
            } else if m.bool_not(c2) == Some(c) || m.bool_not(c) == Some(c2) {
                Some(if want_true { b } else { a })
            } else {
                None
            }
        };

        for b in 0..self.blocks.len() {
            if !reached[b] {
                continue;
            }
            let body_len = self.blocks[b].body.len();
            for pos in 0..body_len {
                let id = self.blocks[b].body[pos];
                if repl[id as usize].is_some() {
                    continue;
                }
                let op = self.insts[id as usize].op.clone();
                match op {
                    Op::Select(c, t, f) if !self.legacy.contains(&id) => {
                        // 1. `isinf_abs`: `select(IsInf(r), abs(r), r) -> r` when `r` cannot be `-inf`.
                        if let Some((r, inverted)) = is_isinf_of(self, c) {
                            let (abs_arm, raw_arm) = if inverted { (f, t) } else { (t, f) };
                            if self.strip(raw_arm) == self.strip(r)
                                && is_abs_of(self, abs_arm, r)
                                && self.type_of(raw_arm) == self.insts[id as usize].ty
                            {
                                let safe = if let Some((nf, _, mi)) = self.nonfinite_cache.as_ref() {
                                    self.cannot_be_neg_inf(r, nf, mi)
                                } else {
                                    self.cannot_be_neg_or_neg_zero(r, 6)
                                };
                                if safe {
                                    repl[id as usize] = Some(raw_arm);
                                    changed = true;
                                    continue;
                                }
                            }
                        }

                        // 2a. Direct `same_cond_sel`: `select(c, select(c, a, _), f)` -> `select(c, a, f)`
                        let new_t = inner_sel_for_cond(self, t, c, true).unwrap_or(t);
                        let new_f = inner_sel_for_cond(self, f, c, false).unwrap_or(f);
                        if new_t != t || new_f != f {
                            self.insts[id as usize].op = Op::Select(c, new_t, new_f);
                            changed = true;
                            continue;
                        }

                        // 2b. Single-use 1-op pure wrapper inside `t` or `f`.
                        for (arm, want_true) in [(t, true), (f, false)] {
                            if let V::Inst(ai) = arm
                                && ai != id
                                && uses.get(ai as usize).copied().unwrap_or(0) == 1
                                && is_pure_single_op(self, ai)
                            {
                                let mut sub_changed = false;
                                let mut aop = self.insts[ai as usize].op.clone();
                                map_operands(&mut aop, |v| {
                                    if let Some(sub) = inner_sel_for_cond(self, v, c, want_true) {
                                        sub_changed = true;
                                        sub
                                    } else {
                                        v
                                    }
                                });
                                if sub_changed {
                                    self.insts[ai as usize].op = aop;
                                    changed = true;
                                }
                            }
                        }
                    }
                    // 3. `sel01_to_icmp`: `icmp eq/ne (select c, k1, k2), k` -> `c` / `!c` / const.
                    Op::Cmp(p @ (pred::EQ | pred::NE), lhs, rhs) => {
                        let pair = if let Some((_, k)) = self.int_k(rhs) {
                            Some((lhs, k))
                        } else if let Some((_, k)) = self.int_k(lhs) {
                            Some((rhs, k))
                        } else {
                            None
                        };
                        if let Some((V::Inst(si), k)) = pair
                            && !self.legacy.contains(&si)
                            && let Op::Select(c, t, f) = self.insts[si as usize].op
                            && let (Some((_, k1)), Some((_, k2))) = (self.int_k(t), self.int_k(f))
                        {
                            let t_hit = (k1 == k) ^ (p == pred::NE);
                            let f_hit = (k2 == k) ^ (p == pred::NE);
                            match (t_hit, f_hit) {
                                (true, true) => {
                                    repl[id as usize] = Some(b_true);
                                    changed = true;
                                }
                                (false, false) => {
                                    repl[id as usize] = Some(b_false);
                                    changed = true;
                                }
                                (true, false) => {
                                    repl[id as usize] = Some(c);
                                    changed = true;
                                }
                                (false, true) => {
                                    self.insts[id as usize].op = Op::Bin(Bin::Xor, c, b_true);
                                    changed = true;
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        if repl.iter().any(Option::is_some) {
            for (b, blk) in self.blocks.iter_mut().enumerate() {
                if !reached[b] {
                    continue;
                }
                blk.body.retain(|&id| repl[id as usize].is_none());
                for &id in blk.phis.iter().chain(&blk.body) {
                    map_operands(&mut self.insts[id as usize].op, |v| resolve(&repl, v));
                }
                if let Some(Term::CondBr(c, t, f)) = blk.term {
                    blk.term = Some(Term::CondBr(resolve(&repl, c), t, f));
                }
            }
        }
        changed
    }

    /// Multi-level backward-anticipable read-only SRV `rawBufferLoad` hoisting:
    /// hoists duplicate `(func, ty, handle, index, offset, mask, align)` SRV loads
    /// that appear across sibling arms (1+ blocks deep) of a conditional branch `d`
    /// whenever every path from `d` to exit reaches a clean occurrence before any
    /// global write/barrier/discard (zero speculative loads).
    pub(super) fn hoist_anticipable_srv_raw_loads(&mut self) -> bool {
        let n = self.blocks.len();
        if n < 3 {
            return false;
        }
        let tree = self.dominator_tree();
        if tree.order.len() < 3 {
            return false;
        }
        let effects = self.effects();
        let (_tin, _tout, _post, loop_depth) = self.dfs_and_loop_depths(&tree);
        let mut def_block = vec![usize::MAX; self.insts.len()];
        let mut has_status_extract = vec![false; self.insts.len()];
        let mut total_live = 0usize;
        for &b in &tree.order {
            total_live += self.blocks[b].phis.len() + self.blocks[b].body.len();
            for &p in &self.blocks[b].phis {
                def_block[p as usize] = b;
            }
            for &id in &self.blocks[b].body {
                def_block[id as usize] = b;
                if let Op::Extract(V::Inst(src), lane) = self.insts[id as usize].op
                    && lane >= 4
                {
                    has_status_extract[src as usize] = true;
                }
            }
        }
        // Only hoist multi-level sibling loads on small/medium shaders with
        // register headroom so mega-shaders (`> 2500` live IR ops) never trade
        // 1-2 hoisted loads for wider live ranges and extra VGPRs/ISA.
        if total_live > 2500 {
            return false;
        }

        let blocks_hoist = |id: u32| -> bool {
            if self.is_global_buffer_write(&effects, id) {
                return true;
            }
            if let Op::Call(f, _) = &self.insts[id as usize].op
                && let Some(func) = self.funcs.get(*f as usize)
            {
                let short = func.name.strip_prefix("dx.op.").unwrap_or(&func.name);
                if short == "barrier" || short.starts_with("discard") {
                    return true;
                }
            }
            false
        };

        let mut blk_has_blocker = vec![false; n];
        for &b in &tree.order {
            blk_has_blocker[b] = self.blocks[b].body.iter().any(|&id| blocks_hoist(id));
        }

        type RawKey = (u32, Ty, V, V, V, u64, u64);
        let match_raw_srv = |id: u32| -> Option<RawKey> {
            if has_status_extract[id as usize] {
                return None;
            }
            let Op::Call(f, args) = &self.insts[id as usize].op else {
                return None;
            };
            let func = self.funcs.get(*f as usize)?;
            if !func.name.starts_with("dx.op.rawBufferLoad.") || args.len() < 6 {
                return None;
            }
            let V::Inst(handle) = args[1] else { return None };
            let Op::Call(annotate, a) = &self.insts[handle as usize].op else {
                return None;
            };
            if self.funcs.get(*annotate as usize)?.name != "dx.op.annotateHandle" {
                return None;
            }
            let V::Const(props) = *a.get(2)? else { return None };
            let Const::Aggregate(words) = &self.consts[props as usize].1 else {
                return None;
            };
            let kind = self.int_k(V::Const(*words.first()?))?;
            if !matches!(kind, (32, 11 | 12)) {
                return None;
            }
            let (_, mask_v) = self.int_k(args[4])?;
            let (_, align_v) = self.int_k(args[5])?;
            Some((*f, self.insts[id as usize].ty, args[1], args[2], args[3], mask_v, align_v))
        };

        // Group leading (before any `blocks_hoist` in their block) read-only SRV loads by key.
        let mut by_key: HashMap<RawKey, Vec<(usize, u32)>> = HashMap::new();
        for &b in &tree.order {
            for &id in &self.blocks[b].body {
                if blocks_hoist(id) {
                    break;
                }
                if let Some(key) = match_raw_srv(id) {
                    by_key.entry(key).or_default().push((b, id));
                }
            }
        }
        // Only keys with occurrences in >= 2 distinct blocks can be hoisted.
        let mut candidates: Vec<(RawKey, Vec<(usize, u32)>)> = by_key
            .into_iter()
            .filter(|(_, occs)| {
                let first = occs[0].0;
                occs.iter().any(|&(b, _)| b != first)
            })
            .collect();
        if candidates.is_empty() {
            return false;
        }
        // Deterministic ordering by first occurrence instruction ID.
        candidates.sort_by_key(|(_, occs)| occs[0].1);

        let mut depth = vec![0usize; n];
        for &b in tree.order.iter().skip(1) {
            depth[b] = depth[tree.idom[b]] + 1;
        }
        let lca_of = |mut a: usize, mut b: usize| -> usize {
            while depth[a] > depth[b] {
                a = tree.idom[a];
            }
            while depth[b] > depth[a] {
                b = tree.idom[b];
            }
            while a != b {
                a = tree.idom[a];
                b = tree.idom[b];
            }
            a
        };

        // Check exact backward anticipability from `d`: every path from `d` to
        // function exit must hit a block in `occ_blks` (which has the load
        // before any blocker) before encountering any `blocks_hoist` block or
        // returning, and without crossing a back-edge out of `d`.
        let anticipable_clean = |d: usize, occs: &[(usize, u32)]| -> bool {
            let mut seen = vec![false; n];
            let mut stack = Vec::new();
            let init = successors(self.blocks[d].term);
            if init.len() < 2 {
                return false;
            }
            for &s in init.iter() {
                if s >= n || s == d {
                    return false;
                }
                if !seen[s] {
                    seen[s] = true;
                    stack.push(s);
                }
            }
            while let Some(cur) = stack.pop() {
                if occs.iter().any(|&(ob, _)| ob == cur) {
                    continue;
                }
                if blk_has_blocker[cur] {
                    return false;
                }
                let succs = successors(self.blocks[cur].term);
                if succs.is_empty() {
                    return false;
                }
                for &s in succs.iter() {
                    if s >= n || !Self::dominates(&tree.idom, d, s) {
                        return false;
                    }
                    if !seen[s] {
                        seen[s] = true;
                        stack.push(s);
                    }
                }
            }
            true
        };

        let mut hoisted_per_blk = vec![0usize; n];
        let mut total_hoisted = 0usize;
        let mut move_out: HashSet<u32> = HashSet::new();
        let mut hoist_to: Vec<Vec<u32>> = vec![Vec::new(); n];
        let mut repl: Vec<Option<V>> = vec![None; self.insts.len()];

        for (_, occs) in candidates {
            if total_hoisted >= 16 {
                break;
            }
            // Deduplicate per block (keep first occurrence in each block).
            let mut uniq: Vec<(usize, u32)> = Vec::new();
            for &(b, id) in &occs {
                if !uniq.iter().any(|&(ub, _)| ub == b) {
                    uniq.push((b, id));
                }
            }
            if uniq.len() < 2 {
                continue;
            }
            let lca = uniq.iter().skip(1).fold(uniq[0].0, |acc, &(b, _)| lca_of(acc, b));
            if uniq.iter().any(|&(b, _)| b == lca) {
                continue;
            }
            // Protect high-VGPR mega-shaders from extending live ranges all the way to Block 0.
            if lca == 0 && total_live > 1200 {
                continue;
            }
            if hoisted_per_blk[lca] >= 8 {
                continue;
            }
            // Never hoist into a deeper loop.
            let min_loop = uniq.iter().map(|&(b, _)| loop_depth[b]).min().unwrap_or(0);
            if loop_depth[lca] > min_loop {
                continue;
            }
            let rep = uniq[0].1;
            // All operands must dominate `lca`.
            let mut ops_dom = true;
            for_each_operand(&self.insts[rep as usize].op, |v| {
                if let V::Inst(op) = v {
                    let db = def_block[op as usize];
                    if db >= n || !Self::dominates(&tree.idom, db, lca) {
                        ops_dom = false;
                    }
                }
            });
            if !ops_dom {
                continue;
            }
            if !anticipable_clean(lca, &uniq) {
                continue;
            }
            // Replace all occurrences dominated by `lca` with the hoisted `rep`.
            move_out.insert(rep);
            hoist_to[lca].push(rep);
            def_block[rep as usize] = lca;
            for &(ob, oid) in &occs {
                if oid != rep && Self::dominates(&tree.idom, lca, ob) {
                    repl[oid as usize] = Some(V::Inst(rep));
                }
            }
            hoisted_per_blk[lca] += 1;
            total_hoisted += 1;
        }

        if total_hoisted == 0 {
            return false;
        }
        for &b in &tree.order {
            self.blocks[b]
                .body
                .retain(|id| !move_out.contains(id) && repl[*id as usize].is_none());
            if !hoist_to[b].is_empty() {
                self.blocks[b].body.extend(hoist_to[b].iter().copied());
            }
        }
        for blk in &mut self.blocks {
            for &id in blk.phis.iter().chain(&blk.body) {
                map_operands(&mut self.insts[id as usize].op, |v| resolve(&repl, v));
            }
            if let Some(Term::CondBr(c, t, f)) = blk.term {
                blk.term = Some(Term::CondBr(resolve(&repl, c), t, f));
            }
        }
        true
    }
}
