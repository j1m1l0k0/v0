//! Operands of masked writes ([`Module::masked_operands`], `LARP_MASKED_OPERANDS`).
//!
//! The lowering writes a register under a lane mask as `new = select(mask, value, old)`,
//! and the next instruction under the same mask reads `new`. In the lanes where the mask
//! holds `new` is `value`, and where it does not, nothing reads what that instruction
//! computes. So the instruction can read `value` itself: the select is left to the reads
//! outside the mask (often none), and `old` is not kept alive for it. Intel's compiler
//! holds a per-lane value in two of its 128 registers at 32 lanes, so long runs of masked
//! writes spill there.
//!
//! Exact for every lane a result is read in. The lanes outside the mask compute with other
//! numbers than before; only instructions that compute a number from their operands and
//! nothing else take part, and samples at a given level (no buffer or texel loads, no handles,
//! no integer division, no derivative).

use super::{Attr, Bin, Module, Op, Term, V};

/// The lanes an instruction's result is read in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Need {
    /// Nothing reads it.
    Nowhere,
    /// Only the lanes where this `i1` value holds.
    Under(V),
    Everywhere,
}

/// How many `and`s deep [`Module::holds_under`] looks.
const DEPTH: u32 = 6;

/// `dx.op` codes that compute their result from their own lane's arguments: the unary,
/// binary and tertiary arithmetic (not `UDiv`, 43) and the bit casts. The derivatives
/// (83 to 86) read other lanes and are not among them.
fn plain_opcode(code: u64) -> bool {
    matches!(code, 6..=42 | 44..=56 | 124..=131)
}

impl Module {
    /// Whether instruction `i` computes its result from its operands in its own lane, with
    /// no effect and no fault whatever they are.
    fn plain(&self, i: u32) -> bool {
        match &self.insts[i as usize].op {
            // the division codes are the float divisions too, which give a number for any operands
            Op::Bin(op, ..) => {
                !matches!(op, Bin::UDiv | Bin::SDiv | Bin::URem)
                    || Some(self.insts[i as usize].ty)
                        == self
                            .type_ids
                            .get(&super::TypeDef::Float)
                            .map(|&t| super::Ty(t))
            }
            Op::Cast(..) | Op::Cmp(..) | Op::Select(..) | Op::Extract(..) => true,
            Op::Call(f, args) => {
                let code = args
                    .first()
                    .and_then(|&a| self.int_k(a))
                    .map(|(_, code)| code);
                match self.funcs[*f as usize].attr {
                    Some(Attr::ReadNone) => code.is_some_and(plain_opcode),
                    // a sample at a given level or with given gradients, at any coordinates
                    Some(Attr::ReadOnly) => matches!(code, Some(62 | 63 | 65)),
                    _ => false,
                }
            }
            _ => false,
        }
    }

    /// Whether `b` holds in every lane where `a` does: the same value, or `a` is an `and`
    /// with a term that says so.
    fn holds_under(&self, a: V, b: V, depth: u32) -> bool {
        if a == b {
            return true;
        }
        let V::Inst(i) = a else { return false };
        match self.insts[i as usize].op {
            Op::Bin(Bin::And, x, y) if depth > 0 => {
                self.holds_under(x, b, depth - 1) || self.holds_under(y, b, depth - 1)
            }
            _ => false,
        }
    }

    /// The lanes of both needs: the wider mask when one holds under the other.
    fn both(&self, a: Need, b: Need) -> Need {
        match (a, b) {
            (Need::Nowhere, n) | (n, Need::Nowhere) => n,
            (Need::Under(x), Need::Under(y)) if self.holds_under(x, y, DEPTH) => Need::Under(y),
            (Need::Under(x), Need::Under(y)) if self.holds_under(y, x, DEPTH) => Need::Under(x),
            _ => Need::Everywhere,
        }
    }

    /// The lanes in which `user` reads its operand `v`, given the lanes `user` is read in.
    fn read_in(&self, user: u32, v: V, of_user: Need) -> Need {
        if !self.plain(user) {
            return Need::Everywhere;
        }
        let Op::Select(c, t, e) = self.insts[user as usize].op else {
            return of_user;
        };
        if c == v || e == v || !matches!(c, V::Inst(_)) {
            return of_user;
        }
        debug_assert_eq!(t, v);
        // the taken arm: where the condition holds, and where the select is read
        match of_user {
            Need::Under(n) if self.holds_under(n, c, DEPTH) => of_user,
            _ => Need::Under(c),
        }
    }

    /// `v`, or what it is in the lanes where `mask` holds: the taken arm of a select whose
    /// condition holds there.
    fn under(&self, mut v: V, masks: &[V]) -> V {
        while let V::Inst(i) = v {
            match self.insts[i as usize].op {
                Op::Select(c, t, _) if masks.iter().any(|&m| self.holds_under(m, c, DEPTH)) => {
                    v = t;
                }
                _ => break,
            }
        }
        v
    }

    /// Gives each instruction that is read only under a mask the operands as they are under
    /// that mask (see the module). Returns how many operands changed.
    pub(crate) fn masked_operands(&mut self) -> usize {
        let n = self.insts.len();
        let mut users: Vec<Vec<u32>> = vec![Vec::new(); n];
        let mut need = vec![Need::Nowhere; n];
        let mut order: Vec<u32> = Vec::new();
        for blk in &self.blocks {
            for &i in blk.phis.iter().chain(&blk.body) {
                order.push(i);
                super::for_each_operand(&self.insts[i as usize].op, |v| {
                    if let V::Inst(d) = v
                        && users[d as usize].last() != Some(&i)
                    {
                        users[d as usize].push(i);
                    }
                });
            }
            if let Some(Term::CondBr(V::Inst(c), ..)) = blk.term {
                need[c as usize] = Need::Everywhere;
            }
        }
        let branched: Vec<bool> = need.iter().map(|&x| x == Need::Everywhere).collect();
        loop {
            let mut changed = false;
            for &i in order.iter().rev() {
                let mut now = if branched[i as usize] {
                    Need::Everywhere
                } else {
                    Need::Nowhere
                };
                for &u in &users[i as usize] {
                    if now == Need::Everywhere {
                        break;
                    }
                    now = self.both(now, self.read_in(u, V::Inst(i), need[u as usize]));
                }
                if now != need[i as usize] {
                    need[i as usize] = now;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        let mut count = 0;
        for &i in &order {
            if !self.plain(i) || need[i as usize] == Need::Nowhere {
                continue;
            }
            let outer = match need[i as usize] {
                Need::Under(m) => Some(m),
                _ => None,
            };
            let mut op = self.insts[i as usize].op.clone();
            match &mut op {
                Op::Select(c, t, e) => {
                    let arm: Vec<V> = outer
                        .into_iter()
                        .chain(matches!(*c, V::Inst(_)).then_some(*c))
                        .collect();
                    let new_t = self.under(*t, &arm);
                    count += usize::from(new_t != *t);
                    *t = new_t;
                    if let Some(m) = outer {
                        let (new_c, new_e) = (self.under(*c, &[m]), self.under(*e, &[m]));
                        count += usize::from(new_c != *c) + usize::from(new_e != *e);
                        (*c, *e) = (new_c, new_e);
                    }
                }
                _ => {
                    let Some(m) = outer else { continue };
                    super::opt::map_operands(&mut op, |v| {
                        let new = self.under(v, &[m]);
                        count += usize::from(new != v);
                        new
                    });
                }
            }
            self.insts[i as usize].op = op;
        }
        count
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Attr, Bin, Module, Op, Term, pred};

    #[test]
    fn masked_operands_bypasses_intermediate_selects_under_same_lane_mask() {
        let mut m = Module::default();
        let void = m.void();
        let i32t = m.int(32);
        let main_ty = m.func_ty(void, vec![]);
        m.function("main", main_ty, None, true);
        let b = m.new_block();
        let in_ty = m.func_ty(i32t, vec![i32t]);
        let input = m.function("dx.op.testInput", in_ty, Some(Attr::NoUnwind), false);
        let store_ty = m.func_ty(void, vec![i32t]);
        let store = m.function("dx.op.testStore", store_ty, Some(Attr::NoUnwind), false);

        let k0 = m.i32(0);
        let k1 = m.i32(1);
        let k2 = m.i32(2);
        let old0 = m.call(b, input, vec![k0]);
        let val0 = m.call(b, input, vec![k1]);
        let flag = m.call(b, input, vec![k2]);
        let mask = m.cmp(b, pred::NE, flag, k0);

        // First masked write: `w1 = select(mask, val0, old0)`
        let w1 = m.select(b, mask, val0, old0);
        // Arithmetic read only under `mask`: `sum = w1 + 1`, `w2 = select(mask, sum, old0)`
        let sum = m.bin(b, Bin::Add, w1, k1);
        let w2 = m.select(b, mask, sum, old0);
        m.call(b, store, vec![w2]);
        m.blocks[b].term = Some(Term::Ret);

        let rewritten = m.masked_operands();
        assert_eq!(rewritten, 1);
        // `sum` now reads `val0` directly instead of keeping `w1` live:
        let super::V::Inst(sum_idx) = sum else {
            panic!()
        };
        assert!(matches!(
            m.insts[sum_idx as usize].op,
            Op::Bin(Bin::Add, a, b_op) if a == val0 && b_op == k1
        ));
    }
}
