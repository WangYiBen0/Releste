//! Camera state and animation for the 3D mountain (vanilla `MountainCamera`).
//!
//! Source: `references/Celeste.exe.cs.d/Celeste/MountainCamera.cs:1-26`,
//! `references/Celeste.exe.cs.d/Celeste/MountainRenderer.cs:1-220`.

use super::math3d::{Mat4, Vec3};

/// The camera transform: position and look-at target.
#[derive(Clone, Copy, Debug)]
pub struct MountainCamera {
    pub position: Vec3,
    pub target: Vec3,
}

impl MountainCamera {
    pub fn new(position: Vec3, target: Vec3) -> Self {
        Self { position, target }
    }

    /// Build the view matrix (vanilla `Matrix.CreateLookAt`).
    pub fn view(&self) -> Mat4 {
        Mat4::look_at(self.position, self.target, Vec3::new(0.0, 1.0, 0.0))
    }
}

/// The four vanilla mountain states; state 3 is the space finale.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MountainState {
    Summit,
    Cliffside,
    Farewell,
    Space,
}

impl MountainState {
    pub fn from_index(i: usize) -> Self {
        match i % 4 {
            0 => Self::Summit,
            1 => Self::Cliffside,
            2 => Self::Farewell,
            _ => Self::Space,
        }
    }
    pub fn index(self) -> usize {
        match self {
            Self::Summit => 0,
            Self::Cliffside => 1,
            Self::Farewell => 2,
            Self::Space => 3,
        }
    }
    /// Fog color (`Calc.HexToColor`), see `MountainModel.cs:92-95`.
    pub fn fog_color(self) -> [u8; 3] {
        match self {
            Self::Summit | Self::Space => [0x01, 0x08, 0x17],
            Self::Cliffside => [0x13, 0x20, 0x3E],
            Self::Farewell => [0x28, 0x1A, 0x35],
        }
    }
    pub fn terrain_sprite(self) -> &'static str {
        match self {
            Self::Space => "mountain_0",
            Self::Summit => "mountain_0",
            Self::Cliffside => "mountain_1",
            Self::Farewell => "mountain_2",
        }
    }
    pub fn building_sprite(self) -> &'static str {
        match self {
            Self::Space | Self::Summit => "buildings_0",
            Self::Cliffside => "buildings_1",
            Self::Farewell => "buildings_2",
        }
    }
    pub fn skybox_sprite(self) -> &'static str {
        match self {
            Self::Space | Self::Summit => "skybox_0",
            Self::Cliffside => "skybox_1",
            Self::Farewell => "skybox_2",
        }
    }
}

/// Camera presets for the four areas (vanilla `AreaData` mountain views).
pub fn area_camera(area: usize) -> MountainCamera {
    match area.min(3) {
        0 => MountainCamera::new(Vec3::new(16.0, 7.0, 0.0), Vec3::new(0.0, 7.0, 0.0)),
        1 => MountainCamera::new(Vec3::new(-10.0, 5.0, 10.0), Vec3::new(0.0, 5.0, 0.0)),
        2 => MountainCamera::new(Vec3::new(0.0, 3.0, -14.0), Vec3::new(0.0, 5.0, 0.0)),
        _ => MountainCamera::new(Vec3::new(12.0, 9.0, 8.0), Vec3::new(0.0, 8.0, 0.0)),
    }
}

/// Ease a camera toward a target (vanilla `EaseCamera`, `Engine.DeltaTime`).
pub fn ease_camera(from: MountainCamera, to: MountainCamera, t: f32) -> MountainCamera {
    let lerp = |a: Vec3, b: Vec3| {
        Vec3::new(
            a.x + (b.x - a.x) * t,
            a.y + (b.y - a.y) * t,
            a.z + (b.z - a.z) * t,
        )
    };
    MountainCamera::new(
        lerp(from.position, to.position),
        lerp(from.target, to.target),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn states_cycle() {
        assert_eq!(MountainState::from_index(4), MountainState::Summit);
        assert_eq!(MountainState::from_index(5), MountainState::Cliffside);
        assert_eq!(MountainState::from_index(6), MountainState::Farewell);
        assert_eq!(MountainState::from_index(7), MountainState::Space);
        assert_eq!(MountainState::Space.index(), 3);
    }
}
