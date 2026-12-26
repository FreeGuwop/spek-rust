//! Chooses which values an axis labels, and how to write them.

/// More steps than this are clutter, however much room there is.
const MOST_STEPS: i32 = 12;

/// Returns the values to label from `min` to `max`: both ends, and as many round values between
/// them as fit without crowding, in at most [`MOST_STEPS`] steps.
///
/// `steps` lists the allowed intervals, smallest first. `length` and `label` are in points.
pub fn ticks(min: i32, max: i32, steps: &[i32], length: f64, label: f64) -> Vec<i32> {
    if max <= min {
        return vec![min];
    }
    let scale = length / f64::from(max - min);
    let fits = |step: i32| f64::from(step) * scale >= label && (max - min - 1) / step < MOST_STEPS;
    let mut ticks = vec![min];
    if let Some(&step) = steps.iter().find(|&&step| fits(step)) {
        let first = (min.div_euclid(step) + 1) * step;
        ticks.extend(
            (first..max)
                .step_by(step as usize)
                .filter(|&tick| f64::from(tick - min) * scale >= label)
                .take_while(|&tick| f64::from(max - tick) * scale >= label),
        );
    }
    ticks.push(max);
    ticks
}

/// In milliseconds, from a hundredth of a second to a day.
pub const TIME_STEPS: &[i32] = &[
    10, 20, 50, 100, 200, 500, 1000, 2000, 5000, 10_000, 20_000, 30_000, 60_000, 120_000, 300_000,
    600_000, 1_200_000, 1_800_000, 3_600_000, 7_200_000, 14_400_000, 28_800_000, 86_400_000,
];
/// In hertz.
pub const FREQUENCY_STEPS: &[i32] = &[1000, 2000, 5000, 10_000, 20_000, 50_000];
/// In decibels.
pub const LEVEL_STEPS: &[i32] = &[1, 2, 5, 10, 20, 50];

/// Writes a time given in milliseconds, cut to at most three decimals.
pub fn time(milliseconds: i32, decimals: u32) -> String {
    let seconds = milliseconds / 1000;
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    let mut text = if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    };
    if decimals > 0 {
        let fraction = milliseconds % 1000 / 10i32.pow(3 - decimals);
        text += &format!(".{fraction:0width$}", width = decimals as usize);
    }
    text
}

/// A time on an axis, with decimals only where they say something.
pub fn time_label(milliseconds: i32) -> String {
    let fraction = milliseconds % 1000;
    let decimals = match milliseconds {
        10_000.. => 0,
        _ if fraction < 10 => 0,
        _ if fraction % 100 < 10 => 1,
        _ => 2,
    };
    time(milliseconds, decimals)
}

/// A length of time in words, for VoiceOver.
pub fn spoken_time(seconds: f64) -> String {
    let total = seconds as u64;
    let parts = [(total / 3600, "hour"), (total / 60 % 60, "minute"), (total % 60, "second")];
    let words: Vec<_> = parts
        .iter()
        .filter(|(count, _)| *count > 0)
        .map(|(count, unit)| format!("{count} {unit}{}", if *count == 1 { "" } else { "s" }))
        .collect();
    if words.is_empty() { "less than a second".to_owned() } else { words.join(" ") }
}

pub fn frequency(hertz: i32) -> String {
    match hertz {
        0 => "0".to_owned(),
        // f64 prints no more decimals than it needs: 5, 22.05.
        _ => format!("{} kHz", f64::from(hertz) / 1000.0),
    }
}

/// A real minus sign lines up better than a hyphen.
pub fn signed(number: i32) -> String {
    if number < 0 { format!("−{}", number.unsigned_abs()) } else { number.to_string() }
}

pub fn level(decibels: i32) -> String {
    signed(decibels) + " dB"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ends_are_always_labelled_and_never_crowded() {
        assert_eq!(
            ticks(0, 22_050, FREQUENCY_STEPS, 400.0, 40.0),
            [0, 5000, 10_000, 15_000, 22_050]
        );
        assert_eq!(ticks(-120, 0, LEVEL_STEPS, 400.0, 40.0), [-120, -100, -80, -60, -40, -20, 0]);
        assert_eq!(ticks(-117, 0, LEVEL_STEPS, 400.0, 40.0), [-117, -100, -80, -60, -40, -20, 0]);
        assert_eq!(ticks(0, 0, TIME_STEPS, 400.0, 40.0), [0]);
        assert_eq!(ticks(0, 3000, TIME_STEPS, 10.0, 40.0), [0, 3000]);
        assert_eq!(ticks(0, 560, TIME_STEPS, 400.0, 40.0), [0, 100, 200, 300, 400, 500, 560]);
    }

    #[test]
    fn large_windows_do_not_fill_with_labels() {
        for max in [560, 8000, 214_000, 3_600_000, 90_000_000] {
            let ticks = ticks(0, max, TIME_STEPS, 5000.0, 40.0);
            assert!((4..=13).contains(&ticks.len()), "{max}: {ticks:?}");
        }
        // Every 2 kHz up to 20, and the end. 22 kHz would run into that.
        assert_eq!(ticks(0, 22_050, FREQUENCY_STEPS, 5000.0, 30.0).len(), 12);
    }

    #[test]
    fn labels_read_naturally() {
        let times = [0, 100, 560, 1000, 2500, 8004, 12_340, 83_000, 3_723_999];
        assert_eq!(
            times.map(time_label),
            ["0:00", "0:00.1", "0:00.56", "0:01", "0:02.5", "0:08", "0:12", "1:23", "1:02:03"]
        );
        assert_eq!((time(83_456, 1), time(83_056, 2)), ("1:23.4".into(), "1:23.05".into()));
        assert_eq!([22_050, 5000, 0].map(frequency), ["22.05 kHz", "5 kHz", "0"]);
        assert_eq!([-40, 0].map(level), ["−40 dB", "0 dB"]);
        assert_eq!(
            [0.4, 61.0, 214.9, 7200.0].map(spoken_time),
            ["less than a second", "1 minute 1 second", "3 minutes 34 seconds", "2 hours"]
        );
    }
}
