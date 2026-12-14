//! Orbit camera with Z up, after three.js OrbitControls as the Electron app configures it:
//! left drag orbits, right drag pans, the wheel zooms, motion is damped. Perspective (38°
//! field of view) or isometric (orthographic) projection, and the app's view presets.

use glam::{Mat4, Vec3, Vec4};

/// Right-handed view matrix.
pub fn look_at_rh(eye: Vec3, center: Vec3, up: Vec3) -> Mat4 {
    let f = (center - eye).normalize();
    let s = f.cross(up).normalize();
    let u = s.cross(f);
    Mat4::from_cols(
        Vec4::new(s.x, u.x, -f.x, 0.0),
        Vec4::new(s.y, u.y, -f.y, 0.0),
        Vec4::new(s.z, u.z, -f.z, 0.0),
        Vec4::new(-s.dot(eye), -u.dot(eye), f.dot(eye), 1.0),
    )
}

/// Right-handed perspective projection to wgpu's 0..1 depth range.
pub fn perspective_rh(fov_y: f32, aspect: f32, near: f32, far: f32) -> Mat4 {
    let f = 1.0 / (fov_y / 2.0).tan();
    let r = far / (near - far);
    Mat4::from_cols(
        Vec4::new(f / aspect, 0.0, 0.0, 0.0),
        Vec4::new(0.0, f, 0.0, 0.0),
        Vec4::new(0.0, 0.0, r, -1.0),
        Vec4::new(0.0, 0.0, r * near, 0.0),
    )
}

/// Right-handed orthographic projection to wgpu's 0..1 depth range.
pub fn orthographic_rh(left: f32, right: f32, bottom: f32, top: f32, near: f32, far: f32) -> Mat4 {
    let w = 1.0 / (right - left);
    let h = 1.0 / (top - bottom);
    let d = 1.0 / (near - far);
    Mat4::from_cols(
        Vec4::new(2.0 * w, 0.0, 0.0, 0.0),
        Vec4::new(0.0, 2.0 * h, 0.0, 0.0),
        Vec4::new(0.0, 0.0, d, 0.0),
        Vec4::new(-(left + right) * w, -(top + bottom) * h, d * near, 1.0),
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Projection {
    Persp,
    Iso,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preset {
    ThreeD,
    Top,
    Front,
    Bottom,
}

pub const FOV_DEG: f32 = 38.0;
const MIN_DIST: f32 = 12.0;
const MAX_DIST: f32 = 400.0;
const MIN_ZOOM: f32 = 0.15;
const MAX_ZOOM: f32 = 12.0;
const DAMPING: f32 = 0.07;

#[derive(Clone, Debug)]
pub struct Camera {
    pub projection: Projection,
    pub position: Vec3,
    pub target: Vec3,
    /// Orthographic half-height (mm) at zoom 1.
    pub ortho_half: f32,
    pub zoom: f32,
    d_theta: f32,
    d_phi: f32,
    pan: Vec3,
}

impl Default for Camera {
    fn default() -> Self {
        Camera {
            projection: Projection::Persp,
            position: Vec3::new(0.0, -68.0, 65.0),
            target: Vec3::new(0.0, 0.0, 2.0),
            ortho_half: 50.0,
            zoom: 1.0,
            d_theta: 0.0,
            d_phi: 0.0,
            pan: Vec3::ZERO,
        }
    }
}

fn tan_half_fov() -> f32 {
    (FOV_DEG.to_radians() / 2.0).tan()
}

impl Camera {
    pub fn view(&self) -> Mat4 {
        look_at_rh(self.position, self.target, Vec3::Z)
    }

    pub fn proj(&self, aspect: f32) -> Mat4 {
        match self.projection {
            Projection::Persp => perspective_rh(FOV_DEG.to_radians(), aspect, 0.1, 2000.0),
            Projection::Iso => {
                let h = self.ortho_half / self.zoom;
                orthographic_rh(-h * aspect, h * aspect, -h, h, -2000.0, 2000.0)
            }
        }
    }

    pub fn view_proj(&self, aspect: f32) -> Mat4 {
        self.proj(aspect) * self.view()
    }

    /// θ and φ in OrbitControls' Y-up frame (Z-up rotated so Z becomes Y).
    fn spherical(&self) -> (f32, f32, f32) {
        let o = self.position - self.target;
        let r = o.length().max(1e-6);
        let theta = o.x.atan2(-o.y);
        let phi = (o.z / r).clamp(-1.0, 1.0).acos();
        (r, theta, phi)
    }

    fn set_spherical(&mut self, r: f32, theta: f32, phi: f32) {
        let phi = phi.clamp(1e-6, std::f32::consts::PI - 1e-6);
        let s = phi.sin();
        self.position = self.target + Vec3::new(r * s * theta.sin(), -r * s * theta.cos(), r * phi.cos());
    }

    /// Left-drag by (dx, dy) pixels in a viewport `height` pixels tall.
    pub fn orbit(&mut self, dx: f32, dy: f32, height: f32) {
        let k = std::f32::consts::TAU / height.max(1.0);
        self.d_theta -= dx * k;
        self.d_phi -= dy * k;
    }

    /// Right-drag by (dx, dy) pixels.
    pub fn pan_by(&mut self, dx: f32, dy: f32, width: f32, height: f32) {
        let view = self.view();
        let inv = view.inverse();
        let x_axis = inv.x_axis.truncate();
        let y_axis = inv.y_axis.truncate();
        let (sx, sy) = match self.projection {
            Projection::Persp => {
                let dist = (self.position - self.target).length() * tan_half_fov();
                (2.0 * dx * dist / height.max(1.0), 2.0 * dy * dist / height.max(1.0))
            }
            Projection::Iso => {
                let h = self.ortho_half / self.zoom;
                let aspect = width / height.max(1.0);
                (dx * (2.0 * h * aspect) / width.max(1.0), dy * (2.0 * h) / height.max(1.0))
            }
        };
        self.pan += -x_axis * sx + y_axis * sy;
    }

    /// Wheel: `amount` > 0 zooms in. One notch (≈50 points) scales by 0.95.
    pub fn zoom_by(&mut self, amount: f32) {
        let scale = 0.95f32.powf(amount.abs() / 50.0);
        match self.projection {
            Projection::Persp => {
                let (r, t, p) = self.spherical();
                let r = if amount > 0.0 { r * scale } else { r / scale };
                self.set_spherical(r.clamp(MIN_DIST, MAX_DIST), t, p);
            }
            Projection::Iso => {
                let z = if amount > 0.0 { self.zoom / scale } else { self.zoom * scale };
                self.zoom = z.clamp(MIN_ZOOM, MAX_ZOOM);
            }
        }
    }

    /// Applies a frame of damped motion. Returns true while the camera is still moving.
    pub fn update(&mut self, dt: f32) -> bool {
        let f = 1.0 - (1.0 - DAMPING).powf((dt * 60.0).clamp(0.0, 10.0));
        let (r, t, p) = self.spherical();
        let r = match self.projection {
            Projection::Persp => r.clamp(MIN_DIST, MAX_DIST),
            Projection::Iso => r,
        };
        let step = self.pan * f;
        self.target += step;
        self.position += step;
        self.set_spherical(r, t + self.d_theta * f, p + self.d_phi * f);
        self.d_theta *= 1.0 - f;
        self.d_phi *= 1.0 - f;
        self.pan *= 1.0 - f;
        let moving = self.d_theta.abs() > 1e-4 || self.d_phi.abs() > 1e-4 || self.pan.length() > 1e-3;
        if !moving {
            self.d_theta = 0.0;
            self.d_phi = 0.0;
            self.pan = Vec3::ZERO;
        }
        moving
    }

    fn stop(&mut self) {
        self.d_theta = 0.0;
        self.d_phi = 0.0;
        self.pan = Vec3::ZERO;
    }

    /// The app's view presets, framing a `plate_w` × `plate_h` label `thickness` tall.
    pub fn preset(&mut self, preset: Preset, plate_w: f32, plate_h: f32, thickness: f32, aspect: f32) {
        self.stop();
        let half_v = (FOV_DEG / 2.0).to_radians();
        let half_h = (half_v.tan() * aspect).atan();
        let fit_w = (plate_w / 2.0) / half_h.tan();
        let fit_h = (plate_h / 2.0) / half_v.tan();
        let dist = (MAX_DIST * 0.9).min(40f32.max(fit_w * 1.25).max(fit_h * 1.25));
        self.target = Vec3::new(0.0, 0.0, thickness / 2.0);
        self.position = match preset {
            Preset::Top => Vec3::new(0.0, -0.01, dist),
            Preset::Front => Vec3::new(0.0, -dist, thickness / 2.0),
            Preset::Bottom => Vec3::new(0.0, -0.01, -dist),
            Preset::ThreeD if self.projection == Projection::Iso => {
                let s = dist / 3f32.sqrt();
                Vec3::new(s, -s, s) + self.target
            }
            Preset::ThreeD => Vec3::new(0.0, -dist * 0.72, dist * 0.7),
        };
        if self.projection == Projection::Iso {
            self.ortho_half = dist * half_v.tan();
            self.zoom = 1.0;
        }
    }

    /// Switches projection keeping the view direction, target and apparent size.
    pub fn set_projection(&mut self, mode: Projection) {
        if mode == self.projection {
            return;
        }
        self.stop();
        let dir = (self.position - self.target).normalize_or(Vec3::Z);
        match mode {
            Projection::Iso => {
                let dist = (self.position - self.target).length();
                self.ortho_half = dist * tan_half_fov();
                self.zoom = 1.0;
                self.position = self.target + dir * dist;
            }
            Projection::Persp => {
                let half = self.ortho_half / self.zoom;
                let dist = (half / tan_half_fov()).clamp(MIN_DIST, MAX_DIST);
                self.position = self.target + dir * dist;
            }
        }
        self.projection = mode;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spherical_round_trip() {
        let mut c = Camera::default();
        let before = c.position;
        let (r, t, p) = c.spherical();
        c.set_spherical(r, t, p);
        assert!((c.position - before).length() < 1e-3);
    }

    #[test]
    fn projection_switch_keeps_direction() {
        let mut c = Camera::default();
        let dir = (c.position - c.target).normalize();
        c.set_projection(Projection::Iso);
        c.set_projection(Projection::Persp);
        assert!(((c.position - c.target).normalize() - dir).length() < 1e-4);
    }
}
