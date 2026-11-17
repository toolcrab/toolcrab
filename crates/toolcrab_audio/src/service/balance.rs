//! The output balance as the mixer shows it: a whole number from -100 (full left) through 0
//! (centre) to 100 (full right), from and to the platform's 0..=1 (0.5 is the centre). Pure.

/// The furthest the balance goes to either side.
pub const MAX_BALANCE: i32 = 100;

/// A balance this close to the centre is the centre, so a slider is easy to centre by hand.
pub const BALANCE_SNAP: i32 = 4;

/// The mixer's balance for the platform's `value` (0..=1), rounded; NaN is the centre.
pub fn balance_from_platform(value: f32) -> i32 {
    if value.is_nan() {
        return 0;
    }
    let balance = ((value.clamp(0.0, 1.0) - 0.5) * 2.0 * MAX_BALANCE as f32).round() as i32;
    balance.clamp(-MAX_BALANCE, MAX_BALANCE)
}

/// The platform's value (0..=1) for the mixer's `balance`, clamped to -100..=100.
pub fn balance_to_platform(balance: i32) -> f32 {
    let balance = balance.clamp(-MAX_BALANCE, MAX_BALANCE);
    0.5 + balance as f32 / (2.0 * MAX_BALANCE as f32)
}

/// `balance` clamped to -100..=100, with values within `BALANCE_SNAP` of the centre made 0.
pub fn snap_balance(balance: i32) -> i32 {
    let balance = balance.clamp(-MAX_BALANCE, MAX_BALANCE);
    if balance.abs() <= BALANCE_SNAP {
        0
    } else {
        balance
    }
}

/// The balance as text: "Centre", "L 30", "R 100".
pub fn balance_label(balance: i32) -> String {
    match balance.clamp(-MAX_BALANCE, MAX_BALANCE) {
        0 => "Centre".to_string(),
        left if left < 0 => format!("L {}", -left),
        right => format!("R {right}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn platform_values_become_whole_balances() {
        assert_eq!(balance_from_platform(0.0), -100);
        assert_eq!(balance_from_platform(0.5), 0);
        assert_eq!(balance_from_platform(1.0), 100);
        assert_eq!(balance_from_platform(0.35), -30);
        assert_eq!(balance_from_platform(0.75), 50);
        // One step is 0.005; a value between two steps rounds to the nearer one.
        assert_eq!(balance_from_platform(0.502), 0);
        assert_eq!(balance_from_platform(0.506), 1);
        assert_eq!(balance_from_platform(0.494), -1);
        assert_eq!(balance_from_platform(0.996), 99);
        assert_eq!(balance_from_platform(0.999), 100);
    }

    #[test]
    fn out_of_range_and_nan_platform_values_stay_in_range() {
        assert_eq!(balance_from_platform(-0.5), -100);
        assert_eq!(balance_from_platform(1.5), 100);
        assert_eq!(balance_from_platform(f32::INFINITY), 100);
        assert_eq!(balance_from_platform(f32::NEG_INFINITY), -100);
        assert_eq!(balance_from_platform(f32::NAN), 0);
    }

    #[test]
    fn balances_become_platform_values() {
        let near = |balance: i32, value: f32| {
            let got = balance_to_platform(balance);
            assert!(
                (got - value).abs() < 1e-6,
                "{balance} gave {got}, not {value}"
            );
        };
        assert_eq!(balance_to_platform(-100), 0.0);
        assert_eq!(balance_to_platform(0), 0.5);
        assert_eq!(balance_to_platform(100), 1.0);
        near(-30, 0.35);
        near(1, 0.505);
        near(-99, 0.005);
        assert_eq!(balance_to_platform(-101), 0.0);
        assert_eq!(balance_to_platform(i32::MAX), 1.0);
        assert_eq!(balance_to_platform(i32::MIN), 0.0);
    }

    #[test]
    fn every_balance_survives_the_round_trip() {
        for balance in -MAX_BALANCE..=MAX_BALANCE {
            assert_eq!(balance_from_platform(balance_to_platform(balance)), balance);
        }
    }

    #[test]
    fn near_the_centre_snaps_to_it() {
        assert_eq!(snap_balance(0), 0);
        assert_eq!(snap_balance(BALANCE_SNAP), 0);
        assert_eq!(snap_balance(-BALANCE_SNAP), 0);
        assert_eq!(snap_balance(BALANCE_SNAP + 1), 5);
        assert_eq!(snap_balance(-BALANCE_SNAP - 1), -5);
        assert_eq!(snap_balance(30), 30);
        assert_eq!(snap_balance(-100), -100);
        assert_eq!(snap_balance(250), 100);
        assert_eq!(snap_balance(-250), -100);
    }

    #[test]
    fn labels_name_the_side() {
        assert_eq!(balance_label(0), "Centre");
        assert_eq!(balance_label(-30), "L 30");
        assert_eq!(balance_label(30), "R 30");
        assert_eq!(balance_label(1), "R 1");
        assert_eq!(balance_label(-1), "L 1");
        assert_eq!(balance_label(100), "R 100");
        assert_eq!(balance_label(-100), "L 100");
        assert_eq!(balance_label(500), "R 100");
    }
}
