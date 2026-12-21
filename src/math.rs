//! Orbit camera shared by the renderer and the input code, so picking rays,
//! drag planes and the drawn image always agree.

use glam::{Mat4, Vec2, Vec3, Vec4Swizzles};

pub const NEAR: f32 = 0.05;
pub const FAR: f32 = 140.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    pub yaw: f32,
    pub pitch: f32,
    pub dist: f32,
    pub target: Vec3,
    pub fov: f32,
}

impl Default for Camera {
    fn default() -> Self {
        Self { yaw: 0.55, pitch: 0.60, dist: 24.0, target: Vec3::new(9.0, 2.1, 6.0), fov: 0.80 }
    }
}

impl Camera {
    pub fn eye(&self) -> Vec3 {
        let (sp, cp) = self.pitch.sin_cos();
        self.target + Vec3::new(self.yaw.sin() * cp, sp, self.yaw.cos() * cp) * self.dist
    }

    pub fn view(&self) -> Mat4 {
        glam::camera::rh::view::look_at_mat4(self.eye(), self.target, Vec3::Y)
    }

    pub fn proj(&self, aspect: f32) -> Mat4 {
        glam::camera::rh::proj::directx::perspective(self.fov, aspect.max(0.01), NEAR, FAR)
    }

    pub fn view_proj(&self, aspect: f32) -> Mat4 {
        self.proj(aspect) * self.view()
    }

    /// World-space ray through a point in a viewport of `size` (logical px).
    pub fn ray(&self, size: Vec2, p: Vec2) -> (Vec3, Vec3) {
        let ndc = Vec2::new(p.x / size.x * 2.0 - 1.0, 1.0 - p.y / size.y * 2.0);
        let inv = self.view_proj(size.x / size.y).inverse();
        let near = inv * ndc.extend(0.0).extend(1.0);
        let far = inv * ndc.extend(1.0).extend(1.0);
        let a = near.xyz() / near.w;
        let b = far.xyz() / far.w;
        (self.eye(), (b - a).normalize())
    }

    /// Screen position (logical px) of a world point, if in front of the camera.
    pub fn project(&self, size: Vec2, world: Vec3) -> Option<Vec2> {
        let clip = self.view_proj(size.x / size.y) * world.extend(1.0);
        if clip.w <= 0.05 {
            return None;
        }
        let ndc = clip.xyz() / clip.w;
        Some(Vec2::new((ndc.x * 0.5 + 0.5) * size.x, (0.5 - ndc.y * 0.5) * size.y))
    }

    pub fn lerp(&self, to: &Camera, t: f32) -> Camera {
        Camera {
            yaw: self.yaw + (to.yaw - self.yaw) * t,
            pitch: self.pitch + (to.pitch - self.pitch) * t,
            dist: self.dist + (to.dist - self.dist) * t,
            target: self.target.lerp(to.target, t),
            fov: self.fov + (to.fov - self.fov) * t,
        }
    }
}

/// Intersection of a ray with the plane `axis = value` (0 = x, 1 = y, 2 = z).
pub fn ray_plane(origin: Vec3, dir: Vec3, axis: usize, value: f32) -> Option<Vec3> {
    let d = dir[axis];
    if d.abs() < 1e-4 {
        return None;
    }
    let t = (value - origin[axis]) / d;
    (t > 0.0).then(|| origin + dir * t)
}

pub fn ease_out_cubic(t: f32) -> f32 {
    1.0 - (1.0 - t.clamp(0.0, 1.0)).powi(3)
}
