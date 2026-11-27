use std::collections::HashMap;

use bevy_ecs::prelude::*;
use vs_core::glam::Vec3;
use vs_core::{Aabb, App, Input, Key, MouseButton, Plugin, Time};
use vs_physics::{CharacterBody, PhysicsConfig, move_and_slide};
use vs_render::RenderQueue;
use vs_voxel::{BlockId, BlockRegistry, VoxelWorld, raycast};
use vs_voxel_adapters::VoxelGeometry;

use crate::base::Base;
use crate::enemy::{Enemy, ray_aabb};
use crate::world::Blocks;

#[derive(Component, Debug)]
pub struct Player {
    pub yaw: f32,
    pub pitch: f32,
    /// Index into [`Hotbar::slots`].
    pub selected: usize,
    prev_position: Vec3,
}

/// Blocks the player has collected. Breaking adds, placing spends.
#[derive(Resource, Debug, Default)]
pub struct Inventory {
    pub counts: HashMap<BlockId, u32>,
}

#[derive(Resource, Debug)]
pub struct Hotbar {
    pub slots: Vec<BlockId>,
}

const WALK_SPEED: f32 = 6.0;
const JUMP_SPEED: f32 = 9.0;
const EYE_HEIGHT: f32 = 1.6;
const REACH: f32 = 6.0;
const MOUSE_SENSITIVITY: f32 = 0.0022;
const PLAYER_DAMAGE: f32 = 1.0;
pub const PLAYER_HALF: Vec3 = Vec3::new(0.3, 0.9, 0.3);

pub struct PlayerPlugin;

impl Plugin for PlayerPlugin {
    fn build(&self, app: &mut App) {
        let blocks = *app.world.resource::<Blocks>();
        let spawn = app.world.resource::<Base>().center() + Vec3::new(3.0, 2.0, 3.0);

        let mut inv = Inventory::default();
        inv.counts.insert(blocks.planks, 64);
        inv.counts.insert(blocks.brick, 16);
        app.world.insert_resource(inv);
        app.world.insert_resource(Hotbar { slots: vec![blocks.planks, blocks.brick, blocks.stone, blocks.dirt] });
        app.world.init_resource::<PhysicsConfig>();

        app.world.spawn((
            Player { yaw: std::f32::consts::PI * 1.25, pitch: -0.2, selected: 0, prev_position: spawn },
            CharacterBody::new(spawn, PLAYER_HALF),
        ));

        app.fixed.add_systems(player_movement);
        app.frame.add_systems((player_look, player_interact, player_camera).chain());
    }
}

fn forward(yaw: f32, pitch: f32) -> Vec3 {
    Vec3::new(yaw.sin() * pitch.cos(), pitch.sin(), -yaw.cos() * pitch.cos())
}

fn player_movement(
    input: Res<Input>,
    time: Res<Time>,
    physics: Res<PhysicsConfig>,
    world: Res<VoxelWorld>,
    registry: Res<BlockRegistry>,
    mut q: Query<(&mut Player, &mut CharacterBody)>,
    mut scratch: Local<Vec<Aabb>>,
) {
    let dt = time.fixed_dt;
    for (mut player, mut body) in &mut q {
        player.prev_position = body.position;

        let fwd = Vec3::new(player.yaw.sin(), 0.0, -player.yaw.cos());
        let right = Vec3::new(-fwd.z, 0.0, fwd.x);
        let mut wish = Vec3::ZERO;
        if input.key_down(Key::W) {
            wish += fwd;
        }
        if input.key_down(Key::S) {
            wish -= fwd;
        }
        if input.key_down(Key::D) {
            wish += right;
        }
        if input.key_down(Key::A) {
            wish -= right;
        }
        let speed = if input.key_down(Key::Shift) { WALK_SPEED * 1.6 } else { WALK_SPEED };
        let wish = wish.normalize_or_zero() * speed;

        // Snappy on the ground, some air control.
        let accel = if body.grounded { 20.0 } else { 4.0 };
        let t = (accel * dt).min(1.0);
        body.velocity.x += (wish.x - body.velocity.x) * t;
        body.velocity.z += (wish.z - body.velocity.z) * t;
        body.velocity += physics.gravity * dt;
        if body.grounded && input.key_down(Key::Space) {
            body.velocity.y = JUMP_SPEED;
        }

        let geo = VoxelGeometry { world: &world, registry: &registry };
        move_and_slide(&mut body, dt, &geo, &mut scratch);

        // Fell out of the world: put back on top.
        if body.position.y < -20.0 {
            body.position.y = 80.0;
            body.velocity = Vec3::ZERO;
        }
    }
}

fn player_look(input: Res<Input>, mut q: Query<&mut Player>) {
    for mut p in &mut q {
        if input.pointer_locked {
            p.yaw += input.mouse_delta.x * MOUSE_SENSITIVITY;
            p.pitch = (p.pitch - input.mouse_delta.y * MOUSE_SENSITIVITY).clamp(-1.55, 1.55);
        }
        for (i, slot) in (1u8..=9).enumerate() {
            if input.key_pressed(Key::Digit(slot)) {
                p.selected = i;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn player_interact(
    input: Res<Input>,
    time: Res<Time>,
    mut world: ResMut<VoxelWorld>,
    registry: Res<BlockRegistry>,
    hotbar: Res<Hotbar>,
    mut inv: ResMut<Inventory>,
    mut player_q: Query<(&mut Player, &CharacterBody), Without<Enemy>>,
    mut enemies: Query<(&mut Enemy, &CharacterBody), Without<Player>>,
) {
    if !input.pointer_locked {
        return;
    }
    let Ok((mut player, body)) = player_q.single_mut() else { return };
    player.selected = player.selected.min(hotbar.slots.len() - 1);
    let eye = body.position.lerp(player.prev_position, 1.0 - time.alpha) + Vec3::Y * EYE_HEIGHT;
    let dir = forward(player.yaw, player.pitch);
    let block_hit = raycast(eye, dir, REACH, |p| registry.is_solid(world.get(p)));

    if input.button_pressed(MouseButton::Left) {
        // Enemies in front of the targeted block take the hit instead.
        let block_dist = block_hit.map_or(REACH, |h| h.distance);
        let target = enemies
            .iter_mut()
            .filter_map(|(e, b)| ray_aabb(eye, dir, &b.aabb()).filter(|&t| t < block_dist).map(|t| (t, e)))
            .min_by(|a, b| a.0.total_cmp(&b.0));
        if let Some((_, mut enemy)) = target {
            enemy.hp -= PLAYER_DAMAGE;
        } else if let Some(hit) = block_hit {
            let id = world.get(hit.voxel);
            if registry.get(id).hardness > 0 {
                world.set(hit.voxel, BlockId::AIR);
                *inv.counts.entry(id).or_default() += 1;
            }
        }
    }

    if input.button_pressed(MouseButton::Right) {
        let Some(hit) = block_hit else { return };
        let place = hit.voxel + hit.normal;
        let block = hotbar.slots[player.selected];
        let have = inv.counts.get(&block).copied().unwrap_or(0);
        let cell = Aabb::new(place.as_vec3(), place.as_vec3() + Vec3::ONE);
        let blocked = body.aabb().intersects(&cell) || enemies.iter().any(|(_, b)| b.aabb().intersects(&cell));
        if have > 0 && !blocked && world.get(place) == BlockId::AIR {
            world.set(place, block);
            inv.counts.insert(block, have - 1);
        }
    }
}

fn player_camera(time: Res<Time>, mut rq: ResMut<RenderQueue>, q: Query<(&Player, &CharacterBody)>) {
    if let Ok((p, body)) = q.single() {
        let pos = p.prev_position.lerp(body.position, time.alpha);
        rq.camera.position = pos + Vec3::Y * EYE_HEIGHT;
        rq.camera.forward = forward(p.yaw, p.pitch);
    }
}
