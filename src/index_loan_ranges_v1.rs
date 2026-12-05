//! Checked arithmetic for a compiler-proven single live array allocation.
//! This module grants NO loan or provenance authority. A caller must prove
//! the common allocation, layout and that every evaluated index remains
//! inside its certificate for the relevant loan lifetime. Unknown facts
//! must remain conflicting in the ownership verifier.
const CAP: u64 = 1u64 << 32;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RangeError {
    InvalidLayout,
    InvalidIndexRange,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct IndexRange {
    pub lo: u64,
    pub hi: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ArrayLayout {
    base: u64,
    count: u64,
    stride: u64,
    field_offset: u64,
    field_width: u64,
}

impl ArrayLayout {
    /// Widened, checked 4 GiB byte geometry. End-exclusive offsets may be 2^32.
    pub fn new(
        base: u64,
        count: u64,
        stride: u64,
        field_offset: u64,
        field_width: u64,
    ) -> Result<Self, RangeError> {
        if count == 0
            || stride == 0
            || field_width == 0
            || field_offset
                .checked_add(field_width)
                .is_none_or(|end| end > stride)
            || count
                .checked_mul(stride)
                .and_then(|size| base.checked_add(size))
                .is_none_or(|end| end > CAP)
        {
            return Err(RangeError::InvalidLayout);
        }
        Ok(Self {
            base,
            count,
            stride,
            field_offset,
            field_width,
        })
    }

    /// Full validated allocation span in the caller's single arena.
    /// This is geometry only, not evidence of liveness or allocation identity.
    pub fn allocation_span(&self) -> (u64, u64) {
        (self.base, self.base + self.count * self.stride)
    }

    fn validate(&self, range: IndexRange) -> Result<(), RangeError> {
        if range.lo >= range.hi || range.hi > self.count {
            return Err(RangeError::InvalidIndexRange);
        }
        Ok(())
    }

    /// Concrete field byte footprint; all arithmetic is bounded by new().
    pub fn field_bytes(&self, index: u64) -> Result<(u64, u64), RangeError> {
        if index >= self.count {
            return Err(RangeError::InvalidIndexRange);
        }
        let lo = self.base + index * self.stride + self.field_offset;
        Ok((lo, lo + self.field_width))
    }

    /// True only when the two complete half-open index ranges are disjoint.
    /// False means a potential conflict, not proof that actual indices alias.
    /// Both operands refer to the same field of the same validated layout.
    pub fn ranges_disjoint(&self, a: IndexRange, b: IndexRange) -> Result<bool, RangeError> {
        self.validate(a)?;
        self.validate(b)?;
        Ok(a.hi <= b.lo || b.hi <= a.lo)
    }
    /// Geometry only: both fields must have a common proven live allocation,
    /// origin, stride, nominal layout and index coverage. No loan authority.
    pub fn field_ranges_disjoint(
        &self,
        a: IndexRange,
        other_offset: u64,
        other_width: u64,
        b: IndexRange,
    ) -> Result<bool, RangeError> {
        self.validate(a)?;
        self.validate(b)?;
        let other_end = other_offset
            .checked_add(other_width)
            .filter(|end| other_width != 0 && *end <= self.stride)
            .ok_or(RangeError::InvalidLayout)?;
        Ok(a.hi <= b.lo || b.hi <= a.lo
            || self.field_offset + self.field_width <= other_offset
            || other_end <= self.field_offset)
    }

}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exhaustive_field_lane_separation() {
        use std::collections::BTreeSet;
        let mut cases = 0u64;
        let mut separated = 0u64;
        for count in 1..=4 {
            for stride in 1..=5 {
                for offset in 0..stride {
                    for width in 1..=stride-offset {
                        let layout = ArrayLayout::new(3, count, stride, offset, width).unwrap();
                        for other_offset in 0..stride {
                            for other_width in 1..=stride-other_offset {
                                for lo in 0..count {
                                    for hi in lo+1..=count {
                                        for other_lo in 0..count {
                                            for other_hi in other_lo+1..=count {
                                                let a = IndexRange { lo, hi };
                                                let b = IndexRange { lo: other_lo, hi: other_hi };
                                                let bytes = |r: IndexRange, o: u64, w: u64| -> BTreeSet<u64> {
                                                    (r.lo..r.hi).flat_map(|i| {
                                                        let start = 3 + i*stride + o;
                                                        start..start+w
                                                    }).collect()
                                                };
                                                let expected = bytes(a, offset, width)
                                                    .is_disjoint(&bytes(b, other_offset, other_width));
                                                let actual = layout.field_ranges_disjoint(a, other_offset, other_width, b).unwrap();
                                                assert_eq!(actual, expected);
                                                cases += 1;
                                                separated += u64::from(actual);
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        assert_eq!((cases, separated), (54166, 27230));
    }

    #[test]
    fn field_lane_rejects_invalid_geometry_before_separation() {
        let l = ArrayLayout::new(0, 2, 4, 0, 2).unwrap();
        let a = IndexRange { lo: 0, hi: 1 };
        let b = IndexRange { lo: 1, hi: 2 };
        for (offset, width) in [(0, 0), (4, 1), (u64::MAX, 2), (0, 5)] {
            assert_eq!(l.field_ranges_disjoint(a, offset, width, b), Err(RangeError::InvalidLayout));
        }
        for bad in [IndexRange { lo: 1, hi: 1 }, IndexRange { lo: 0, hi: 3 }] {
            assert_eq!(l.field_ranges_disjoint(a, 2, 2, bad), Err(RangeError::InvalidIndexRange));
            assert_eq!(l.field_ranges_disjoint(bad, 2, 2, b), Err(RangeError::InvalidIndexRange));
        }
        let full = IndexRange { lo: 0, hi: 2 };
        assert_eq!(l.field_ranges_disjoint(full, 2, 2, full), Ok(true));
        assert_eq!(l.field_ranges_disjoint(full, 1, 2, full), Ok(false));
        let last = ArrayLayout::new(CAP-4, 1, 4, 0, 2).unwrap();
        assert_eq!(last.field_ranges_disjoint(a, 2, 2, a), Ok(true));
    }


    #[test]
    fn exhaustive_concrete_byte_footprints() {
        let mut layouts = 0u64;
        let mut cases = 0u64;
        let mut separated = 0u64;
        let mut byte_pairs = 0u64;
        for count in 1..=5 {
            for stride in 1..=5 {
                for offset in 0..stride {
                    for width in 1..=stride - offset {
                        let layout = ArrayLayout::new(3, count, stride, offset, width).unwrap();
                        layouts += 1;
                        for lo in 0..count {
                            for hi in lo + 1..=count {
                                for other_lo in 0..count {
                                    for other_hi in other_lo + 1..=count {
                                        let mut overlap = false;
                                        for i in lo..hi {
                                            for j in other_lo..other_hi {
                                                let ai = 3 + i * stride + offset;
                                                let bj = 3 + j * stride + offset;
                                                let (a0, a1) = layout.field_bytes(i).unwrap();
                                                let (b0, b1) = layout.field_bytes(j).unwrap();
                                                assert_eq!((a0, a1), (ai, ai + width));
                                                assert_eq!((b0, b1), (bj, bj + width));
                                                for x in ai..ai + width {
                                                    for y in bj..bj + width {
                                                        byte_pairs += 1;
                                                        overlap |= x == y;
                                                    }
                                                }
                                            }
                                        }
                                        let actual = layout
                                            .ranges_disjoint(
                                                IndexRange { lo, hi },
                                                IndexRange {
                                                    lo: other_lo,
                                                    hi: other_hi,
                                                },
                                            )
                                            .unwrap();
                                        assert_eq!(actual, !overlap);
                                        separated += u64::from(actual);
                                        cases += 1;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        assert_eq!(layouts, 175);
        assert_eq!(cases, 12985);
        assert_eq!(separated, 3920);
        assert_eq!(byte_pairs, 317044);
        println!("layout cases={layouts} range pairs={cases} disjoint={separated} byte pairs={byte_pairs}");
    }

    #[test]
    fn rejects_malformed_and_overflowing_geometry() {
        for (base, count, stride, offset, width) in [
            (0, 0, 1, 0, 1),
            (0, 1, 0, 0, 1),
            (0, 1, 1, 0, 0),
            (0, 1, 1, 1, 1),
            (0, 1, 1, u64::MAX, 2),
            (0, u64::MAX, 2, 0, 1),
            (u64::MAX, 1, 1, 0, 1),
            (CAP - 1, 1, 2, 0, 1),
            (CAP, 1, 1, 0, 1),
            (0, 1, 2, 0, 3),
        ] {
            assert_eq!(
                ArrayLayout::new(base, count, stride, offset, width),
                Err(RangeError::InvalidLayout)
            );
        }
        let l = ArrayLayout::new(CAP - 6, 2, 3, 1, 2).unwrap();
        assert_eq!(l.field_bytes(1), Ok((CAP - 2, CAP)));
        assert_eq!(l.field_bytes(2), Err(RangeError::InvalidIndexRange));
        let good = IndexRange { lo: 0, hi: 1 };
        for bad in [
            IndexRange { lo: 0, hi: 0 },
            IndexRange { lo: 2, hi: 1 },
            IndexRange { lo: 0, hi: 3 },
            IndexRange {
                lo: u64::MAX,
                hi: u64::MAX,
            },
        ] {
            assert_eq!(
                l.ranges_disjoint(good, bad),
                Err(RangeError::InvalidIndexRange)
            );
            assert_eq!(
                l.ranges_disjoint(bad, good),
                Err(RangeError::InvalidIndexRange)
            );
        }
        assert_eq!(
            l.ranges_disjoint(good, IndexRange { lo: 1, hi: 2 }),
            Ok(true)
        );
        assert_eq!(l.ranges_disjoint(good, good), Ok(false));
        let full = ArrayLayout::new(0, CAP, 1, 0, 1).unwrap();
        assert_eq!(full.field_bytes(CAP - 1), Ok((CAP - 1, CAP)));
        assert_eq!(full.field_bytes(CAP), Err(RangeError::InvalidIndexRange));
    }
}
