//! Where files are placed when they are shown or merged together.

use glam::{DMat3, DMat4, DVec3};

/// Where a file is placed: moved by `at` (metres) after turning it about X, then Y, then Z
/// (degrees), all about the zero point of the file.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct Position {
    pub at: [f64; 3],
    pub turn: [f64; 3],
}

/// The coordinates everything is shown in: those of the first file.
#[derive(Clone, Copy, Debug)]
pub struct Space {
    /// Metres per unit.
    pub unit: f64,
    /// Added to a position to get that in the file.
    pub origin: [f64; 3],
}

impl Position {
    pub fn is_zero(&self) -> bool {
        *self == Position::default()
    }

    pub fn rotation(&self) -> DMat3 {
        let [x, y, z] = self.turn.map(|d| {
            // Exact for right angles.
            let q = d / 90.0;
            let (s, c) = if q == q.round() {
                [(0.0, 1.0), (1.0, 0.0), (0.0, -1.0), (-1.0, 0.0)][q.rem_euclid(4.0) as usize]
            } else {
                d.to_radians().sin_cos()
            };
            (s, c)
        });
        let rx = DMat3::from_cols(
            DVec3::X,
            DVec3::new(0.0, x.1, x.0),
            DVec3::new(0.0, -x.0, x.1),
        );
        let ry = DMat3::from_cols(
            DVec3::new(y.1, 0.0, -y.0),
            DVec3::Y,
            DVec3::new(y.0, 0.0, y.1),
        );
        let rz = DMat3::from_cols(
            DVec3::new(z.1, z.0, 0.0),
            DVec3::new(-z.0, z.1, 0.0),
            DVec3::Z,
        );
        rz * ry * rx
    }

    /// From the coordinates of a file's geometry to those of the view.
    pub fn matrix(&self, space: Space, unit: f64, origin: [f64; 3]) -> DMat4 {
        let scale = unit / space.unit;
        let m = self.rotation() * scale;
        let t =
            m * DVec3::from(origin) + DVec3::from(self.at) / space.unit - DVec3::from(space.origin);
        DMat4::from_cols(
            m.x_axis.extend(0.0),
            m.y_axis.extend(0.0),
            m.z_axis.extend(0.0),
            t.extend(1.0),
        )
    }
}
