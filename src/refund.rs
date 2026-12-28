//! Traveller / host cancellation refund policy.
//!
//! Boundaries use `start_time.saturating_sub(now)` as time-until-start.
//! Inclusive lower bounds for traveller cancel:
//! - `>= FOUR_WEEKS` → 70/15/15 (traveller/host/ops)
//! - `>= TWO_WEEKS` (and < 4 weeks) → 50/35/15
//! - `< TWO_WEEKS` → 0/80/20
//!
//! These refunds are the default. `cancel_with_terms` takes others for each window.
//! Operations then keeps its share above, or what is left when that is less, and
//! the Host receives the rest.
//!
//! Host cancellation → 100% traveller refund of escrow (fee handled separately).
//!
//! Remainder after flooring goes to Operations when ops share > 0; otherwise host;
//! otherwise traveller.
use crate::errors::Error;
use crate::split::bps_floor;
use crate::types::{
    BPS_DENOM, CANCEL_OPS_BPS, CancelSettlement, CancelledBy, FOUR_WEEKS, TWO_WEEKS,
};

/// Index of the window in [`DEFAULT_REFUND_BPS`] and other refund terms.
fn refund_window(start_time: u64, now: u64) -> usize {
    let until_start = start_time.saturating_sub(now);
    if until_start >= FOUR_WEEKS {
        0
    } else if until_start >= TWO_WEEKS {
        1
    } else {
        2
    }
}

/// Refunds are at most 100%, and cancelling earlier never refunds less.
pub fn validate_refund_terms(refund_bps: &[u32; 3]) -> Result<(), Error> {
    let [early, middle, late] = *refund_bps;
    if early > BPS_DENOM || middle > early || late > middle {
        return Err(Error::InvalidRefundTerms);
    }
    Ok(())
}

/// Pure refund computation for escrow — does not include host $5 fee.
pub fn compute_refund(
    amount: i128,
    start_time: u64,
    now: u64,
    cancelled_by: CancelledBy,
    refund_bps: &[u32; 3],
) -> Result<CancelSettlement, Error> {
    if amount <= 0 {
        return Err(Error::InvalidAmount);
    }

    if cancelled_by == CancelledBy::Host {
        return Ok(CancelSettlement {
            traveller_amount: amount,
            host_amount: 0,
            ops_amount: 0,
        });
    }

    if cancelled_by != CancelledBy::Traveller {
        return Err(Error::InvalidAmount);
    }

    let window = refund_window(start_time, now);
    let traveller_bps = *refund_bps.get(window).ok_or(Error::InvalidRefundTerms)?;
    // Operations keeps its usual share, or what is left when that is less.
    let left = BPS_DENOM
        .checked_sub(traveller_bps)
        .ok_or(Error::InvalidRefundTerms)?;
    let ops_bps = CANCEL_OPS_BPS[window].min(left);
    let host_bps = left - ops_bps;

    let mut traveller_amount = bps_floor(amount, traveller_bps)?;
    let mut host_amount = bps_floor(amount, host_bps)?;
    let mut ops_amount = bps_floor(amount, ops_bps)?;

    let sum = traveller_amount
        .checked_add(host_amount)
        .and_then(|v| v.checked_add(ops_amount))
        .ok_or(Error::MathError)?;
    let remainder = amount.checked_sub(sum).ok_or(Error::MathError)?;

    if ops_bps > 0 {
        ops_amount = ops_amount.checked_add(remainder).ok_or(Error::MathError)?;
    } else if host_bps > 0 {
        host_amount = host_amount.checked_add(remainder).ok_or(Error::MathError)?;
    } else {
        traveller_amount = traveller_amount
            .checked_add(remainder)
            .ok_or(Error::MathError)?;
    }

    let total = traveller_amount
        .checked_add(host_amount)
        .and_then(|v| v.checked_add(ops_amount))
        .ok_or(Error::MathError)?;
    if total != amount {
        return Err(Error::MathError);
    }

    Ok(CancelSettlement {
        traveller_amount,
        host_amount,
        ops_amount,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::DEFAULT_REFUND_BPS;

    fn shares(amount: i128, until_start: u64, refund_bps: [u32; 3]) -> (i128, i128, i128) {
        let s =
            compute_refund(amount, until_start, 0, CancelledBy::Traveller, &refund_bps).unwrap();
        assert_eq!(s.traveller_amount + s.host_amount + s.ops_amount, amount);
        (s.traveller_amount, s.host_amount, s.ops_amount)
    }

    #[test]
    fn custom_terms_pick_the_window() {
        let terms = [10_000, 9_000, 5_000];
        assert_eq!(shares(100, FOUR_WEEKS, terms), (100, 0, 0));
        // Less than the usual 15% is left, so Operations receives all of it.
        assert_eq!(shares(100, FOUR_WEEKS - 1, terms), (90, 0, 10));
        assert_eq!(shares(100, TWO_WEEKS, terms), (90, 0, 10));
        assert_eq!(shares(100, TWO_WEEKS - 1, terms), (50, 30, 20));
        assert_eq!(shares(100, 0, terms), (50, 30, 20));
        assert_eq!(shares(100, 0, [0, 0, 0]), (0, 80, 20));
    }

    #[test]
    fn custom_terms_sum_for_any_amount() {
        for amount in [1i128, 3, 7, 99, 10_001, i128::MAX] {
            for bps in [0u32, 1, 3_333, 7_999, 8_000, 8_001, 8_500, 9_999, 10_000] {
                for until_start in [0, TWO_WEEKS, FOUR_WEEKS] {
                    shares(amount, until_start, [bps; 3]);
                }
            }
        }
    }

    #[test]
    fn terms_are_checked() {
        for good in [DEFAULT_REFUND_BPS, [0; 3], [10_000; 3], [10_000, 0, 0]] {
            assert_eq!(validate_refund_terms(&good), Ok(()));
        }
        for bad in [
            [10_001, 0, 0],
            [u32::MAX; 3],
            [5_000, 5_001, 0],
            [5_000, 0, 1],
            [0, 0, 5_000],
        ] {
            assert_eq!(validate_refund_terms(&bad), Err(Error::InvalidRefundTerms));
        }
    }

    #[test]
    fn host_cancel_full_refund() {
        let s = compute_refund(100, 1_000_000, 0, CancelledBy::Host, &DEFAULT_REFUND_BPS).unwrap();
        assert_eq!(s.traveller_amount, 100);
        assert_eq!(s.host_amount, 0);
        assert_eq!(s.ops_amount, 0);
    }

    #[test]
    fn ge_four_weeks() {
        let s = compute_refund(
            100,
            FOUR_WEEKS + 100,
            0,
            CancelledBy::Traveller,
            &DEFAULT_REFUND_BPS,
        )
        .unwrap();
        assert_eq!(s.traveller_amount, 70);
        assert_eq!(s.host_amount, 15);
        assert_eq!(s.ops_amount, 15);
    }

    #[test]
    fn exactly_four_weeks() {
        let s = compute_refund(
            100,
            FOUR_WEEKS,
            0,
            CancelledBy::Traveller,
            &DEFAULT_REFUND_BPS,
        )
        .unwrap();
        assert_eq!(s.traveller_amount, 70);
    }

    #[test]
    fn just_below_four_weeks() {
        let s = compute_refund(
            100,
            FOUR_WEEKS - 1,
            0,
            CancelledBy::Traveller,
            &DEFAULT_REFUND_BPS,
        )
        .unwrap();
        assert_eq!(s.traveller_amount, 50);
        assert_eq!(s.host_amount, 35);
        assert_eq!(s.ops_amount, 15);
    }

    #[test]
    fn exactly_two_weeks() {
        let s = compute_refund(
            100,
            TWO_WEEKS,
            0,
            CancelledBy::Traveller,
            &DEFAULT_REFUND_BPS,
        )
        .unwrap();
        assert_eq!(s.traveller_amount, 50);
    }

    #[test]
    fn just_below_two_weeks() {
        let s = compute_refund(
            100,
            TWO_WEEKS - 1,
            0,
            CancelledBy::Traveller,
            &DEFAULT_REFUND_BPS,
        )
        .unwrap();
        assert_eq!(s.traveller_amount, 0);
        assert_eq!(s.host_amount, 80);
        assert_eq!(s.ops_amount, 20);
    }

    #[test]
    fn amounts_sum() {
        for amount in [1i128, 3, 7, 50, 99, 100, 10_000] {
            for &delta in &[0u64, TWO_WEEKS - 1, TWO_WEEKS, FOUR_WEEKS - 1, FOUR_WEEKS] {
                let s = compute_refund(
                    amount,
                    delta,
                    0,
                    CancelledBy::Traveller,
                    &DEFAULT_REFUND_BPS,
                )
                .unwrap();
                assert_eq!(s.traveller_amount + s.host_amount + s.ops_amount, amount);
            }
        }
    }
}
