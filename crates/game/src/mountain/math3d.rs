/// A 3D vector.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vec3 {
    pub x: f32,
    pub y: f32,
    pub z: f32,
}

impl Vec3 {
    pub fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }
    pub fn sub(self, o: Self) -> Self {
        Self::new(self.x - o.x, self.y - o.y, self.z - o.z)
    }
    pub fn dot(self, o: Self) -> f32 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }
    pub fn cross(self, o: Self) -> Self {
        Self::new(
            self.y * o.z - self.z * o.y,
            self.z * o.x - self.x * o.z,
            self.x * o.y - self.y * o.x,
        )
    }
    pub fn len(self) -> f32 {
        self.dot(self).sqrt()
    }
    pub fn normalize(self) -> Self {
        let l = self.len();
        if l == 0.0 {
            self
        } else {
            Self::new(self.x / l, self.y / l, self.z / l)
        }
    }
    pub fn scale(self, s: f32) -> Self {
        Self::new(self.x * s, self.y * s, self.z * s)
    }
    pub fn add(self, o: Self) -> Self {
        Self::new(self.x + o.x, self.y + o.y, self.z + o.z)
    }
}

/// A 4x4 row-major matrix, matching XNA `Matrix` multiplication order.
///
/// XNA stores matrices row-major and multiplies row vectors on the left:
/// `clip = p * WVP`. `WGSL` reads mat4x4 as column-major, so uploading the
/// row-major bytes unchanged yields W = M^T and `W * p == p * M` holds.
#[derive(Clone, Copy, Debug)]
pub struct Mat4(pub [[f32; 4]; 4]);

impl Mat4 {
    pub fn identity() -> Self {
        Self([
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ])
    }
    pub fn multiply(self, b: Self) -> Self {
        let a = self.0;
        let mut out = [[0.0f32; 4]; 4];
        for (r, row) in out.iter_mut().enumerate() {
            for (c, cell) in row.iter_mut().enumerate() {
                for (k, &av) in a[r].iter().enumerate() {
                    *cell += av * b.0[k][c];
                }
            }
        }
        Self(out)
    }
    /// Transform a point (w=1), returning the homogeneous result.
    pub fn transform_point(self, p: Vec3) -> [f32; 4] {
        let m = self.0;
        [
            m[0][0] * p.x + m[1][0] * p.y + m[2][0] * p.z + m[3][0],
            m[0][1] * p.x + m[1][1] * p.y + m[2][1] * p.z + m[3][1],
            m[0][2] * p.x + m[1][2] * p.y + m[2][2] * p.z + m[3][2],
            m[0][3] * p.x + m[1][3] * p.y + m[2][3] * p.z + m[3][3],
        ]
    }
    /// Transform a direction (w=0).
    pub fn transform_dir(self, p: Vec3) -> Vec3 {
        let m = self.0;
        Vec3::new(
            m[0][0] * p.x + m[1][0] * p.y + m[2][0] * p.z,
            m[0][1] * p.x + m[1][1] * p.y + m[2][1] * p.z,
            m[0][2] * p.x + m[1][2] * p.y + m[2][2] * p.z,
        )
    }
    /// XNA `Matrix.CreatePerspectiveFOV` (DirectX depth 0..1).
    /// references/Celeste.exe.cs.d/Celeste/MountainModel.cs:253.
    ///
    /// Row-major, row-vector layout (`clip = p * P`): FNA sets `M33 = far/(near-far)`,
    /// `M34 = -1` and `M43 = near*far/(near-far)`. In 0-based storage that is
    /// `[2][2] = far*nf`, `[2][3] = -1`, `[3][2] = near*far*nf`.
    pub fn perspective(fov_y: f32, aspect: f32, near: f32, far: f32) -> Self {
        let f = 1.0 / (fov_y * 0.5).tan();
        let nf = 1.0 / (near - far);
        Self([
            [f / aspect, 0.0, 0.0, 0.0],
            [0.0, f, 0.0, 0.0],
            [0.0, 0.0, far * nf, -1.0],
            [0.0, 0.0, near * far * nf, 0.0],
        ])
    }
    /// FNA/XNA `Matrix.CreateLookAt` (right-handed):
    /// `z = normalize(eye - target)`, `x = normalize(cross(up, z))`, `y = cross(z, x)`,
    /// translation row `-dot(basis, eye)`.
    /// Source: FNA `Matrix.CreateLookAt`; used by `QuaternionExt.LookAt`
    /// (references/Celeste.exe.cs.d/Monocle/QuaternionExt.cs:14-17).
    pub fn look_at(eye: Vec3, target: Vec3, up: Vec3) -> Self {
        let z = eye.sub(target).normalize();
        let x = up.cross(z).normalize();
        let y = z.cross(x);
        Self([
            [x.x, y.x, z.x, 0.0],
            [x.y, y.y, z.y, 0.0],
            [x.z, y.z, z.z, 0.0],
            [-x.dot(eye), -y.dot(eye), -z.dot(eye), 1.0],
        ])
    }
    /// Rotation-only part of [`Mat4::look_at`], for `QuaternionExt.LookAt`.
    ///
    /// Vanilla stores a quaternion built from `CreateLookAt(Position, Target, Up)`
    /// and applies `Translation(-Position) * FromQuaternion(rotation)`
    /// (references/Celeste.exe.cs.d/Celeste/MountainModel.cs:248-255).
    pub fn look_at_rotation(eye: Vec3, target: Vec3, up: Vec3) -> Self {
        let mut m = Self::look_at(eye, target, up);
        m.0[3][0] = 0.0;
        m.0[3][1] = 0.0;
        m.0[3][2] = 0.0;
        m.0[3][3] = 1.0;
        m
    }
    pub fn translation(x: f32, y: f32, z: f32) -> Self {
        let mut m = Self::identity();
        m.0[3][0] = x;
        m.0[3][1] = y;
        m.0[3][2] = z;
        m
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn perspective_maps_near_far() {
        let p = Mat4::perspective(std::f32::consts::FRAC_PI_4, 16.0 / 9.0, 0.25, 50.0);
        // XNA row-vector layout: clip = p * P, so z_ndc = clip.z / clip.w.
        // The camera looks along -Z in the right-handed view (z_view = -distance),
        // and XNA maps the near plane to 0 and the far plane to 1.
        let near = p.transform_point(Vec3::new(0.0, 0.0, -0.25));
        let far = p.transform_point(Vec3::new(0.0, 0.0, -50.0));
        assert!(near[3] > 0.0 && far[3] > 0.0);
        assert!((near[2] / near[3]).abs() < 1e-4);
        assert!((far[2] / far[3] - 1.0).abs() < 1e-4);
    }
}
