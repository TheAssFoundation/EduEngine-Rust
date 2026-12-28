//! What falls, rolls and stands: the engine's rigid bodies and colliders, moved by rapier instead of PhysX. The rules are
//! EduEngine's: gravity 9.81, 120 steps a second, density 10, and a collider belongs to the nearest body above it.
use crate::level::{Level, Shape};
use glam::{Mat4, Quat, Vec3};
use rapier3d::prelude::*;

pub const STEP: f32 = 1.0 / 120.0;

pub struct Physics {
    pipeline: PhysicsPipeline,
    parameters: IntegrationParameters,
    islands: IslandManager,
    broad: DefaultBroadPhase,
    narrow: NarrowPhase,
    bodies: RigidBodySet,
    colliders: ColliderSet,
    joints: ImpulseJointSet,
    multibody: MultibodyJointSet,
    soft: SoftBodySet,
    ccd: CCDSolver,
    /// moving bodies with their nodes
    moving: Vec<(usize, RigidBodyHandle)>,
    left: f32,
}

// rapier has its own version of the vector library, so numbers cross here one by one.
fn pose(position: Vec3, rotation: Quat) -> Pose {
    Pose::from_parts(Vector::new(position.x, position.y, position.z), Rotation::from_xyzw(rotation.x, rotation.y, rotation.z, rotation.w))
}

fn place(world: &Mat4) -> (Vec3, Quat, Vec3) {
    let (scale, rotation, position) = world.to_scale_rotation_translation();
    (position, rotation.normalize(), scale)
}

impl Physics {
    pub fn new(level: &Level) -> Self {
        let world = level.world();
        let (mut bodies, mut colliders, mut moving) = (RigidBodySet::new(), ColliderSet::new(), vec![]);
        let mut body_of = std::collections::HashMap::new();
        for body in &level.bodies {
            let (position, rotation, _) = place(&world[body.node]);
            if !position.is_finite() || !rotation.is_finite() {
                continue;
            }
            let mut axes = LockedAxes::empty();
            let all = [
                LockedAxes::TRANSLATION_LOCKED_X,
                LockedAxes::TRANSLATION_LOCKED_Y,
                LockedAxes::TRANSLATION_LOCKED_Z,
                LockedAxes::ROTATION_LOCKED_X,
                LockedAxes::ROTATION_LOCKED_Y,
                LockedAxes::ROTATION_LOCKED_Z,
            ];
            for (axis, frozen) in all.into_iter().zip(body.freeze_position.into_iter().chain(body.freeze_rotation)) {
                axes.set(axis, frozen);
            }
            let kind = if body.fixed { RigidBodyBuilder::fixed() } else { RigidBodyBuilder::dynamic() };
            let handle = bodies.insert(kind.pose(pose(position, rotation)).locked_axes(axes));
            body_of.insert(body.node, (handle, position, rotation));
            if !body.fixed {
                moving.push((body.node, handle));
            }
        }
        for c in &level.colliders {
            let mut at = Some(c.node);
            let owner = loop {
                match at {
                    Some(n) => match body_of.get(&n) {
                        Some(body) => break Some(body),
                        None => at = level.nodes[n].parent,
                    },
                    None => break None,
                }
            };
            // As in the engine: without a body there is nothing to collide with.
            let Some((handle, body_position, body_rotation)) = owner else { continue };
            let (position, rotation, scale) = place(&world[c.node]);
            let scale = scale.abs();
            let builder = match c.shape {
                Shape::Box(size) => {
                    let half = (size.abs() * scale / 2.0).max(Vec3::splat(1e-4));
                    ColliderBuilder::cuboid(half.x, half.y, half.z)
                }
                Shape::Sphere(radius) => ColliderBuilder::ball((radius.abs() * scale.max_element()).max(1e-4)),
                Shape::Capsule { radius, half_height } => {
                    ColliderBuilder::capsule_x((half_height.abs() * scale.x).max(1e-4), (radius.abs() * scale.y.max(scale.z)).max(1e-4))
                }
            };
            let back = body_rotation.inverse();
            colliders.insert_with_parent(
                builder
                    .position(pose(back * (position - *body_position), back * rotation))
                    .density(10.0)
                    .friction(c.friction)
                    .restitution(c.restitution)
                    .sensor(c.trigger),
                *handle,
                &mut bodies,
            );
        }
        Self {
            pipeline: PhysicsPipeline::new(),
            parameters: IntegrationParameters { dt: STEP, ..Default::default() },
            islands: IslandManager::new(),
            broad: DefaultBroadPhase::new(),
            narrow: NarrowPhase::new(),
            bodies,
            colliders,
            joints: ImpulseJointSet::new(),
            multibody: MultibodyJointSet::new(),
            soft: SoftBodySet::new(),
            ccd: CCDSolver::new(),
            moving,
            left: 0.0,
        }
    }

    /// How many bodies can move.
    pub fn moving(&self) -> usize {
        self.moving.len()
    }

    /// Lets `seconds` pass and puts the nodes of `level` where their bodies are. Returns the steps taken.
    pub fn advance(&mut self, level: &mut Level, seconds: f32) -> u32 {
        self.left += seconds.max(0.0);
        let mut steps = 0;
        while self.left >= STEP {
            self.left -= STEP;
            steps += 1;
            self.pipeline.step(
                Vector::new(0.0, -9.81, 0.0),
                &self.parameters,
                &mut self.islands,
                &mut self.broad,
                &mut self.narrow,
                &mut self.bodies,
                &mut self.colliders,
                &mut self.joints,
                &mut self.multibody,
                &mut self.soft,
                &mut self.ccd,
                &(),
                &(),
            );
        }
        if steps > 0 {
            for &(node, handle) in &self.moving {
                let body = &self.bodies[handle];
                let (p, r) = (body.translation(), body.rotation());
                let (mut position, mut rotation) = (Vec3::new(p.x, p.y, p.z), Quat::from_xyzw(r.x, r.y, r.z, r.w));
                // The place is in the world; a node has it relative to its parent.
                let mut line = vec![];
                let mut parent = level.nodes[node].parent;
                while let Some(n) = parent {
                    line.push(n);
                    parent = level.nodes[n].parent;
                }
                for n in line.into_iter().rev() {
                    let above = &level.nodes[n];
                    let back = above.rotation.inverse();
                    position = back * (position - above.position) / above.scale;
                    rotation = back * rotation;
                }
                if position.is_finite() && rotation.is_finite() {
                    level.nodes[node].position = position;
                    level.nodes[node].rotation = rotation.normalize();
                }
            }
        }
        steps
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::level::{Edit, Project};

    fn level(bodies: &[(&str, bool, Vec3, Vec3)]) -> Level {
        let mut p = Project::new(std::path::Path::new("/nonexistent")).unwrap();
        for (shape, fixed, position, scale) in bodies {
            p.add_shape(shape, Some(*fixed), &Edit { position: Some(*position), scale: Some(*scale), ..Default::default() }).unwrap();
        }
        p.level().unwrap()
    }

    #[test]
    fn a_ball_falls_as_far_as_it_should_and_rests_on_the_floor() {
        let mut l =
            level(&[("cube", true, Vec3::new(0.0, -0.5, 0.0), Vec3::new(20.0, 1.0, 20.0)), ("sphere", false, Vec3::Y * 10.0, Vec3::ONE)]);
        let ball = l.nodes.len() - 1;
        let mut physics = Physics::new(&l);
        assert_eq!(physics.advance(&mut l, 1.0), 120);
        // half g t squared, and what 120 steps a second add to it
        assert!((l.nodes[ball].position.y - (10.0 - 4.905)).abs() < 0.06, "{}", l.nodes[ball].position.y);
        physics.advance(&mut l, 8.0);
        assert!((l.nodes[ball].position.y - 1.0).abs() < 0.02, "{}", l.nodes[ball].position.y);
        assert_eq!(l.nodes[ball - 1].position, Vec3::new(0.0, -0.5, 0.0));
    }

    #[test]
    fn the_same_start_gives_the_same_end() {
        let run = || {
            let mut l = level(&[
                ("plane", true, Vec3::ZERO, Vec3::splat(20.0)),
                ("cube", false, Vec3::new(0.1, 3.0, 0.0), Vec3::ONE),
                ("capsule", false, Vec3::new(0.0, 5.0, 0.1), Vec3::ONE),
            ]);
            Physics::new(&l).advance(&mut l, 3.0);
            l.nodes.iter().map(|n| (n.position, n.rotation)).collect::<Vec<_>>()
        };
        assert_eq!(run(), run());
    }

    #[test]
    fn a_body_below_a_parent_falls_straight_down() {
        let mut l = level(&[
            ("cube", true, Vec3::new(0.0, -0.5, 0.0), Vec3::new(20.0, 1.0, 20.0)),
            ("cube", false, Vec3::new(2.0, 4.0, 0.0), Vec3::ONE),
        ]);
        let cube = l.nodes.len() - 1;
        // Hang it below the sun, which is turned and stands somewhere else.
        let above = l.world()[0];
        let own = above.inverse() * l.world()[cube];
        let (scale, rotation, position) = own.to_scale_rotation_translation();
        (l.nodes[cube].parent, l.nodes[cube].scale, l.nodes[cube].rotation, l.nodes[cube].position) = (Some(0), scale, rotation, position);
        // Still in the air: 4 minus half g t squared.
        Physics::new(&l).advance(&mut l, 0.6);
        let end = l.world()[cube].transform_point3(Vec3::ZERO);
        assert!((end - Vec3::new(2.0, 2.234, 0.0)).length() < 0.03, "{end}");
    }
}
