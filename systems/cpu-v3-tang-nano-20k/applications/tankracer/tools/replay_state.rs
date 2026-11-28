//! Visual state has stable identities; geometry is published only when revised.
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use tankracer_assets::mesh::{Geometry, SourceMaterial};
use tankracer_game::effect_pool::{Quad, QuadBlend};
use tankracer_game::{
    actor_startup::Actor, explosion::Sprite, pose::Pose, scenery, session::Session,
};
#[derive(Default)]
pub struct Capture {
    revisions: BTreeMap<String, u64>,
}
fn pose(p: Pose) -> Value {
    json!({"position":p.position,"basis":p.matrix.0})
}
fn sprite(s: &Sprite) -> Value {
    json!({"material":s.material,"position":s.position,"flags":s.flags,"depth_bias":s.depth_bias,"size":s.size,"uv":s.uv,"color":s.color,"rotation":s.rotation})
}
fn quad(q: &Quad) -> Value {
    let blend = match q.style.blend {
        QuadBlend::Alpha => json!("alpha"),
        QuadBlend::Additive => json!("additive"),
        QuadBlend::Material => json!("material"),
        QuadBlend::Other(value) => json!({"source":value}),
    };
    json!({"points":q.points,"material":q.material,"blend":blend,"color":q.style.color,"uv":q.style.uv})
}
fn geometry(g: &Geometry, materials: &[SourceMaterial]) -> Value {
    let mut faces = Vec::new();
    for f in &g.triangles {
        faces.push(json!({"indices":f.indices,"uv":f.uv,"normal":f.normal,"color":f.color,"sides":f.sides,"flags":f.flags,"material":f.material.map(|m|m.index()),"billboard":f.billboard.as_ref().map(|b|json!({"center":b.center,"half_width":b.half_width,"positive_vertices":b.positive_vertices}))}));
    }
    let names: Vec<_> = materials.iter().map(|m| m.name.as_str()).collect();
    json!({"vertices":g.vertices,"faces":faces,"materials":names})
}
impl Capture {
    fn mesh(
        &mut self,
        updates: &mut Map<String, Value>,
        key: String,
        version: u64,
        g: &Geometry,
        m: &[SourceMaterial],
    ) {
        if self.revisions.get(&key) == Some(&version) {
            return;
        }
        self.revisions.insert(key.clone(), version);
        updates.insert(key, json!({"revision":version,"geometry":geometry(g,m)}));
    }
    pub fn frame(&mut self, s: &Session, scenery: &scenery::Loaded) -> Value {
        let w = s.world();
        let c = &w.objects.components;
        let mut vehicles = Map::new();
        let mut updates = Map::new();
        for (id, entry) in w.vehicles.entries.iter().enumerate() {
            let Some(p) = entry else { continue };
            let a = &p.physics.motion.poses;
            let mut parts = Map::new();
            for (part, mesh) in p.model.parts.iter().enumerate() {
                if let Some(mesh) = mesh {
                    let key = format!("vehicle:{id}:{part}");
                    self.mesh(
                        &mut updates,
                        key.clone(),
                        mesh.revision(),
                        mesh.geometry(),
                        &mesh.source.materials,
                    );
                    parts.insert(
                        part.to_string(),
                        json!({"mesh":key,"revision":mesh.revision()}),
                    );
                }
            }
            let poses = json!({"body":pose(a.body),"turret":pose(a.turret),"gun":pose(a.gun),"left_track":pose(a.tracks[0]),"right_track":pose(a.tracks[1]),"under":pose(a.attachments[0]),"end":pose(a.attachments[1]),"bottom":{"position":a.bottom_position,"basis":a.reference.0},"aerial":tankracer_scene::vehicle::aerial::poses(p).map(pose)});
            let shadow = format!("vehicle:{id}:shadow");
            self.mesh(
                &mut updates,
                shadow.clone(),
                p.model.shadow.revision(),
                p.model.shadow.geometry(),
                &p.model.shadow.source.materials,
            );
            vehicles.insert(id.to_string(),json!({"entity":p.physics.entity.0,"slot":p.slot,"visible":p.visible,"parts":parts,"poses":poses,"track_travel":p.tracks.travel,"shadow":shadow,"shaded":p.physics.contact.sampling.primary.special_count as i8>1,
    "hull":{"position":p.physics.motion.hull.position,"basis":p.physics.motion.hull.matrix.0,"vertices":p.physics.motion.hull.vertices},
    "smoke":p.smoke.particles.map(|v|json!({"position":v.position,"life":v.life,"size":v.size,"rotation":v.rotation,"direction":v.direction,"expanding":v.expanding})),
    "spray":p.spray.particles.map(|v|json!({"position":v.position,"life":v.life,"size":v.size,"rotation":v.rotation,"kind":v.kind,"side":v.side})),
    "boost":{"active":p.prefix.boost.active,"applied":p.prefix.boost.applied,"phase":p.prefix.boost.phase,"power":p.prefix.boost.power,"timer":p.prefix.boost.timer,"drive_tail":p.physics.powertrain.boost_target,"offset":p.model.config.tank.turbo_offset,"depth_material":p.physics.collision.material},
    "spin":{"flags":p.prefix.spin.flags,"visible":p.prefix.spin.visible,"color":p.prefix.spin.color,"angle":p.prefix.spin.angle,"speed":p.prefix.spin.speed,"disabled":p.prefix.spin.disabled}}));
        }
        for (id, m) in c.surfaces.meshes.iter() {
            self.mesh(
                &mut updates,
                format!("scene:{}", id.index()),
                m.version,
                m.geometry,
                m.materials,
            );
        }
        let mut objects = Map::new();
        for (id, entry) in c.objects.iter().enumerate() {
            let Some(o) = entry else { continue };
            let collider = &w.objects.world.colliders[id];
            let d = &o.data;
            let mut debris = Value::Null;
            if let Some(d) = &d.debris {
                let mut pieces = Vec::new();
                for (i, p) in d.pieces.iter().enumerate() {
                    let mesh = p.source.as_ref().map(|source| {
                        let key = format!("debris:{id}:{i}");
                        self.mesh(
                            &mut updates,
                            key.clone(),
                            0,
                            &source.geometry,
                            &source.materials,
                        );
                        key
                    });
                    pieces.push(json!({"mesh":mesh,"position":p.position,"basis":p.matrix.0,"translation":p.translation,"flags":p.flags,"sprite_angle":p.sprite_angle}));
                }
                debris = json!({"flags":d.flags,"retired":d.retired,"pieces":pieces,"sprite":d.sprite.as_ref().map(|v|json!({"material":v.material.map(|m|m.0),"position":v.position,"flags":v.flags,"size":v.size,"uv":v.uv,"color":v.color})),"animation":d.animation.as_ref().map(|v|json!({"material":v.material.map(|m|m.0),"position":v.position,"blend":v.blend,"rotation":v.rotation,"size":v.size,"uv":v.uv,"color":v.color,"cycle":v.cycle,"cycles":v.cycles}))});
            }
            objects.insert(id.to_string(),json!({"entity":collider.entity.0,"pose":pose(collider.pose),"reference":collider.external_basis.map(|m|m.0),"flags":w.objects.world.objects[id].flags,"mesh":d.mesh.map(|m|format!("scene:{}",m.index())),"auxiliary_mesh":o.auxiliary_mesh.map(|m|format!("scene:{}",m.index())),"auxiliary_active":o.auxiliary_active,"visibility":{"entered":d.visibility.entered,"distance":d.visibility.distance,"add_lap":d.visibility.add_lap,"remove_lap":d.visibility.remove_lap},"sort_position":d.sort_position,"debris":debris}));
        }
        let mut quads = Map::new();
        for (i, q) in w.shared.pool.quads.iter().enumerate() {
            if !q.is_free() {
                quads.insert(i.to_string(), quad(q));
            }
        }
        let mut lines = Map::new();
        for (i, l) in w.shared.pool.lines.iter().enumerate() {
            if !l.is_free() {
                lines.insert(i.to_string(), json!({"points":l.points,"colors":l.colors}));
            }
        }
        let mut projectiles = Map::new();
        for (id, p) in c.projectiles.entries() {
            let mut trails = Vec::new();
            for t in &p.trails {
                if t.active {
                    trails.push(sprite(&t.sprite));
                }
            }
            projectiles.insert(id.0.to_string(),json!({"kind":p.kind.index(),"sprite":sprite(&p.sprite),"flags":p.flags,"reference":p.reference.map(|m|m.0),"trails":trails,"uv_time":p.uv_time,"flash_alpha":p.flash_alpha,"flash_views":p.flash_views}));
        }
        let mut actors = Map::new();
        for (id, a) in c.actors.entries() {
            let value = match a {
                Actor::Flock(f) => {
                    json!({"kind":"flock","meshes":f.meshes.iter().map(|m|format!("scene:{}",m.index())).collect::<Vec<_>>(),"birds":f.birds.iter().map(|b|json!({"pose":pose(b.pose),"active":b.active})).collect::<Vec<_>>()})
                }
                Actor::Train(t) => {
                    json!({"kind":"train","meshes":t.meshes.iter().map(|m|format!("scene:{}",m.index())).collect::<Vec<_>>(),"active":t.travel.active,"running":t.travel.running,"angle":t.travel.angle,"tilt":t.travel.tilt,"base_matrix":t.base_matrix.0,"origin":t.origin,"propeller":t.propeller.as_ref().map(|p|json!({"pivot":p.pivot,"matrix":p.matrix.0}))})
                }
                Actor::Smoker(t) => {
                    json!({"kind":"smoker","visible":t.visible,"material":t.material,"white":t.white,"billow":t.billow,"particles":t.particles.iter().map(|p|json!({"position":p.position,"size":p.size,"rotation":p.rotation,"active":p.active,"life":p.life})).collect::<Vec<_>>()})
                }
                Actor::Emitter(e) => {
                    json!({"kind":"emitter","mesh":e.mesh.map(|m|format!("scene:{}",m.index())),"material":e.material,"texture":e.texture,"color":e.color,"alpha":e.alpha,"glow":e.glow,"offset":e.offset,"pitch":e.pitch,"timer":e.timer,"size":e.size})
                }
                Actor::Powerup(p) => {
                    json!({"kind":"pickup","item":p.kind,"parachute_mesh":p.parachute_mesh.map(|m|format!("scene:{}",m.index())),"parachute":p.flight.parachute.map(pose),"phase":p.phase,"regeneration":p.regeneration,"disabled":p.flight.disabled,"blink_time":p.flight.blink_time,"blink_count":p.flight.blink_count})
                }
                Actor::Background {
                    position,
                    shake,
                    triggered,
                    ..
                } => {
                    json!({"kind":"background","position":position,"shake":shake,"triggered":triggered})
                }
                Actor::Trackcam(_) => json!({"kind":"trackcam"}),
                Actor::Noisy { .. } => json!({"kind":"sound-only"}),
                Actor::Lamps(l) => {
                    json!({"kind":"lamps","material":l.material,"size":l.size,"depth_bias":l.depth_offset,"entries":l.entries.iter().map(|v|json!({"position":v.position,"color":v.color,"visible":v.visible,"kind":v.kind})).collect::<Vec<_>>()})
                }
            };
            actors.insert(id.0.to_string(), value);
        }
        let mut explosions = Map::new();
        for (id, v) in c.explosions.iter().enumerate() {
            if let Some(v) = v {
                explosions.insert(id.to_string(),json!({"sprite":sprite(&v.sprite),"visible":v.visible,"smoke":v.smoke.map(|p|json!({"sprite":sprite(&p.sprite),"active":p.active})),"fragments":v.fragments.map(|f|json!({"position":f.position,"size":f.size,"rotation":f.rotation})),"fragment_count":v.fragment_count,"fragment_uv":v.fragment_uv,"band":v.band,"ring":v.ring}));
            }
        }
        let mut ufos = Map::new();
        for (id, v) in c.ufos.iter().enumerate() {
            if let Some(v) = v {
                ufos.insert(id.to_string(),json!({"target":v.target.0,"flags":v.flags,"point":v.point,"fade":v.fade,"view":v.view,"arrived":v.arrived,"sprite":sprite(&v.sprite)}));
            }
        }
        let mut mines = Map::new();
        for (id, v) in c.mines.entries() {
            mines.insert(
                id.0.to_string(),
                json!({"kind":v.kind,"armed":v.armed,"count":v.count,"owner":v.owner.map(|v|v.0)}),
            );
        }
        for name in ["flame4.sm", "shield.sm", "aerial.sm"] {
            if let Some(m) = scenery.models.get(name) {
                self.mesh(
                    &mut updates,
                    format!("prototype:{name}"),
                    0,
                    &m.geometry,
                    &m.materials,
                );
            }
        }
        let debris=w.shared.debris.banks.map(|b|json!({"owner":b.owner.map(|v|v.0),"particles":b.particles.map(|p|json!({"position":p.position,"color":p.color,"active":p.active,"size":p.size}))}));
        let shields=w.shared.shield.banks.each_ref().map(|b|json!({"tail":b.tail,"orbits":b.orbits.map(|o|json!({"position":o.position,"size":o.size,"spin":o.spin,"pitch":o.pitch,"yaw":o.yaw}))}));
        let pickups=w.shared.pickup.banks.each_ref().map(|b|json!({"active":b.active,"projected":b.projected,"follow":b.follow,"target":b.target.map(|v|v.0),"life":b.life,"origin":b.origin,"position":b.position,"inner_radius":b.inner_radius,"outer_radius":b.outer_radius,"flare_radius":b.flare_radius,"rays":b.rays.map(|r|json!({"angles":r.angles,"palette_index":r.palette_index,"quad":quad(&r.quad)})),"rings":b.rings.map(|r|quad(&r.quad))}));
        json!({"frame":w.frame,"rng":w.shared.random,"camera":{"position":s.camera().position,"basis":s.camera().matrix.0},"vehicles":vehicles,"objects":objects,"actors":actors,"projectiles":projectiles,"explosions":explosions,"ufos":ufos,"mines":mines,"quads":quads,"lines":lines,"mesh_updates":updates,"overlay":c.overlay,"vehicle_debris":debris,"shields":shields,"pickup_lights":pickups,"weapon_glows":{"homing":sprite(&c.projectiles.flight.homing_glow),"concussion":sprite(&c.projectiles.flight.concussion_glow)},"boost_uv":{"delta":w.shared.boost.texture_delta,"source":w.shared.boost.source_uv,"current":w.shared.boost.current_uv},"view":{"visible":w.shared.view.visible,"position":w.shared.view.position,"basis":w.shared.view.matrix.0},"visible_vehicles":w.vehicles.visible.iter().map(|v|v.0).collect::<Vec<_>>(),"ordinary_objects":c.ordinary.iter().map(|v|v.0).collect::<Vec<_>>(),"special_objects":c.special.iter().map(|v|v.0).collect::<Vec<_>>()})
    }
}
