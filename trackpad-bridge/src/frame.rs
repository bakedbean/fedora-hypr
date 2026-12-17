//! Wire format: one text frame per line.
//!
//! `a 1` / `a 0` the laptop is / isn't being controlled, `p` keepalive,
//! `t ID,X,Y ...` every contact now on the trackpad (`t` alone: none).

/// More contacts than this never reach the touchpad.
pub const MAX_TOUCHES: usize = 10;

/// One finger. Coordinates run 0..=1 from the bottom left, as macOS reports them.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Touch {
    pub id: i32,
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Frame {
    Active(bool),
    Touches(Vec<Touch>),
    Ping,
}

impl Frame {
    pub fn encode(&self) -> String {
        match self {
            Frame::Active(on) => format!("a {}\n", u8::from(*on)),
            Frame::Ping => "p\n".into(),
            Frame::Touches(touches) => {
                let mut line = String::from("t");
                for t in touches {
                    line += &format!(" {},{:.5},{:.5}", t.id, t.x, t.y);
                }
                line + "\n"
            }
        }
    }

    /// `None` for anything malformed; out-of-range coordinates are clamped.
    pub fn parse(line: &str) -> Option<Frame> {
        let mut words = line.split_whitespace();
        let kind = words.next()?;
        if kind == "t" {
            let touches = words.take(MAX_TOUCHES).map(parse_touch).collect::<Option<_>>()?;
            return Some(Frame::Touches(touches));
        }
        match (kind, words.next(), words.next()) {
            ("a", Some("1"), None) => Some(Frame::Active(true)),
            ("a", Some("0"), None) => Some(Frame::Active(false)),
            ("p", None, None) => Some(Frame::Ping),
            _ => None,
        }
    }
}

fn parse_touch(word: &str) -> Option<Touch> {
    let mut parts = word.split(',');
    let id = parts.next()?.parse().ok()?;
    let mut coordinate = || {
        let value: f32 = parts.next()?.parse().ok()?;
        value.is_finite().then(|| value.clamp(0.0, 1.0))
    };
    let (x, y) = (coordinate()?, coordinate()?);
    parts.next().is_none().then_some(Touch { id, x, y })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(id: i32, x: f32, y: f32) -> Touch {
        Touch { id, x, y }
    }

    #[test]
    fn roundtrip() {
        for (frame, line) in [
            (Frame::Active(true), "a 1\n"),
            (Frame::Active(false), "a 0\n"),
            (Frame::Ping, "p\n"),
            (Frame::Touches(vec![]), "t\n"),
            (
                Frame::Touches(vec![t(1, 0.25, 0.5), t(7, 1.0, 0.0)]),
                "t 1,0.25000,0.50000 7,1.00000,0.00000\n",
            ),
        ] {
            assert_eq!(frame.encode(), line);
            assert_eq!(Frame::parse(line), Some(frame));
        }
    }

    #[test]
    fn rejects_garbage() {
        for line in [
            "",
            "x",
            "a",
            "a 2",
            "a 1 1",
            "p 1",
            "t 1,2",
            "t 1,0.1,0.2,0.3",
            "t 1,nan,0.5",
            "t 1,inf,0.5",
            "t x,0.1,0.1",
        ] {
            assert_eq!(Frame::parse(line), None, "{line:?}");
        }
    }

    #[test]
    fn clamps_out_of_range() {
        assert_eq!(Frame::parse("t 1,-0.5,1.5"), Some(Frame::Touches(vec![t(1, 0.0, 1.0)])));
    }

    #[test]
    fn caps_contacts() {
        let line = (0..12).fold("t".to_string(), |s, i| format!("{s} {i},0.5,0.5"));
        let Some(Frame::Touches(touches)) = Frame::parse(&line) else {
            panic!("no frame")
        };
        assert_eq!(
            touches.iter().map(|t| t.id).collect::<Vec<_>>(),
            (0..10).collect::<Vec<_>>()
        );
    }
}
