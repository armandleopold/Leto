//! HDR pictures on a screen that shows none.
//!
//! A PC sends HDR to a device whose screen shows it, and Windows shows it
//! there as it is (`straight.rs`). Where the window draws the pictures
//! instead, it draws an ordinary one: light as bright as paper stays what
//! it is, and what is brighter is brought down to fit, so that a lamp is
//! still brighter than the wall it hangs on.
//!
//! The planes then hold the eight highest of the ten bits of each number,
//! which is enough for a picture nobody chose HDR for.

/// How bright paper is in HDR, in candelas a square metre: what BT.2408
/// says of the white of an ordinary picture.
const PAPER: f32 = 203.0;

/// Up to here, of paper, light stays what it is. The rest of the way to
/// white is for all that is brighter.
const KEPT: f32 = 0.75;

/// How bright a step of SMPTE ST 2084 is, from 0 to 1, in candelas a square
/// metre.
pub fn light_of(step: f32) -> f32 {
    let grown = step.max(0.0).powf(1.0 / 78.843_75);
    let low = (grown - 0.835_937_5).max(0.0);
    10_000.0 * (low / (18.851_563 - 18.6875 * grown)).powf(1.0 / 0.159_301_76)
}

/// The step that is `light` candelas a square metre bright.
#[cfg(test)]
pub fn step_of(light: f32) -> f32 {
    let grown = (light.max(0.0) / 10_000.0).powf(0.159_301_76);
    ((0.835_937_5 + 18.851_563 * grown) / (1.0 + 18.6875 * grown)).powf(78.843_75)
}

/// The pixel an ordinary screen shows for brightness and two colours of
/// BT.2020 in HDR, in limited range.
pub fn to_screen([y, u, v]: [u8; 3]) -> [u8; 3] {
    let y = (f32::from(y) - 16.0) / 219.0;
    let [blue, red] = [u, v].map(|colour| (f32::from(colour) - 128.0) / 224.0);
    let steps = [y + 1.4746 * red, y - 0.164_55 * blue - 0.571_35 * red, y + 1.8814 * blue];
    let [r, g, b] = steps.map(|step| light_of(step.min(1.0)) / PAPER);
    // From the colours of BT.2020 to those of an ordinary screen.
    let shown = [
        1.6605 * r - 0.5876 * g - 0.0728 * b,
        -0.1246 * r + 1.1329 * g - 0.0083 * b,
        -0.0182 * r - 0.1006 * g + 1.1187 * b,
    ]
    .map(|part| part.max(0.0));
    let most = shown.into_iter().fold(0.0, f32::max);
    let fits = if most <= KEPT {
        1.0
    } else {
        (KEPT + (1.0 - KEPT) * (1.0 - (-(most - KEPT) / (1.0 - KEPT)).exp())) / most
    };
    shown.map(|part| {
        let part = part * fits;
        let written =
            if part <= 0.003_130_8 { 12.92 * part } else { 1.055 * part.powf(1.0 / 2.4) - 0.055 };
        (written * 255.0).round().clamp(0.0, 255.0) as u8
    })
}

/// The same for the programs of `card.rs`, which draw ordinary pictures too:
/// `hdr` says which one it is. `y` and `c` are as read from the planes.
pub const TO_SCREEN: &str = r"
uniform bool hdr;
vec3 light_of(vec3 stepped) {
    vec3 grown = pow(clamp(stepped, 0.0, 1.0), vec3(1.0 / 78.84375));
    vec3 low = max(grown - 0.8359375, 0.0);
    return 10000.0 / 203.0 * pow(low / (18.8515625 - 18.6875 * grown), vec3(1.0 / 0.1593017578125));
}
vec4 on_screen(float bright, vec2 coloured) {
    float y = 1.1641 * (bright - 16.0 / 255.0);
    vec2 c = coloured - 128.0 / 255.0;
    if (!hdr) {
        return vec4(
            y + 1.5977 * c.y,
            y - 0.3906 * c.x - 0.8125 * c.y,
            y + 2.0156 * c.x,
            1.0
        );
    }
    vec3 light = light_of(vec3(
        y + 1.6787 * c.y,
        y - 0.1873 * c.x - 0.6504 * c.y,
        y + 2.1418 * c.x
    ));
    vec3 shown = max(vec3(
        dot(light, vec3(1.6605, -0.5876, -0.0728)),
        dot(light, vec3(-0.1246, 1.1329, -0.0083)),
        dot(light, vec3(-0.0182, -0.1006, 1.1187))
    ), 0.0);
    float most = max(shown.r, max(shown.g, shown.b));
    if (most > 0.75) {
        shown *= (0.75 + 0.25 * (1.0 - exp((0.75 - most) / 0.25))) / most;
    }
    vec3 low = 12.92 * shown;
    vec3 high = 1.055 * pow(shown, vec3(1.0 / 2.4)) - 0.055;
    return vec4(mix(high, low, vec3(lessThanEqual(shown, vec3(0.0031308)))), 1.0);
}
";

#[cfg(test)]
mod tests {
    use super::*;

    /// A grey of so many candelas, as the planes hold it.
    fn grey(light: f32) -> [u8; 3] {
        [(16.0 + 219.0 * step_of(light)).round() as u8, 128, 128]
    }

    #[test]
    fn the_steps_are_those_of_the_standard() {
        // As its tables give them: 100 candelas, paper, and the brightest.
        for (light, step) in [(0.0, 0.0), (100.0, 0.508_1), (203.0, 0.580_7), (10_000.0, 1.0)] {
            assert!((step_of(light) - step).abs() < 0.001, "{light}: {}", step_of(light));
            assert!((light_of(step) - light).abs() <= light * 0.01 + 0.01, "{}", light_of(step));
        }
    }

    #[test]
    fn what_is_brighter_than_paper_stays_brighter_and_never_leaves_the_screen() {
        assert_eq!(to_screen(grey(0.0)), [0, 0, 0]);
        // Half as bright as paper is what an ordinary picture writes 188.
        let half = to_screen(grey(PAPER / 2.0));
        assert!(half.iter().all(|part| part.abs_diff(188) <= 3), "{half:?}");
        let [paper, lamp, sun] = [PAPER, 400.0, 10_000.0].map(|light| to_screen(grey(light))[1]);
        assert!(225 < paper && paper < lamp && lamp <= sun && sun >= 254, "{paper} {lamp} {sun}");
    }

    #[test]
    fn a_red_stays_red() {
        // The red of an ordinary screen at half the light of paper, in the
        // colours of BT.2020.
        let steps = [0.6274, 0.0691, 0.0164].map(|part| step_of(part * PAPER / 2.0));
        let y = 0.2627 * steps[0] + 0.678 * steps[1] + 0.0593 * steps[2];
        let planes = [
            16.0 + 219.0 * y,
            128.0 + 224.0 * (steps[2] - y) / 1.8814,
            128.0 + 224.0 * (steps[0] - y) / 1.4746,
        ]
        .map(|number| number.round() as u8);
        let [red, green, blue] = to_screen(planes);
        assert!(red.abs_diff(188) <= 6 && green <= 40 && blue <= 40, "{red} {green} {blue}");
    }
}
