//! Inspect the packed CB or execute it on the programmable GP cycle model.
use crate::dsl_rt::*;
mod gpu_api;
use gpu_api::*;
mod surface;
use surface::*;
mod boot_resources;
use boot_resources::*;

#[static_buffer]
const COLOR: Rgb565Surface = Rgb565Surface::allocate();
#[static_buffer]
const DEPTH: DepthSurface = DepthSurface::allocate();
#[static_buffer]
const COMMANDS: CommandMemory = CommandMemory::allocate(4096, 4096);
#[static_buffer]
const PART: PreparedMemory = PreparedMemory::allocate(4096, 4096);

const POSE: Pose = Pose::translation(Vec3::new(fix!(0), fix!(0), fix!(-3)));
const WORLD: Mat3x4 = POSE.world_matrix();
const NORMAL: Mat3x3 = POSE.normal_matrix();
const PROJECTION: Projection = Projection::from_focal_pixels(fix!(200), fix!(199));

fn main() {
    let mut gpu = Gpu::init(GpuConfig::single(COMMANDS));
    let mut commands = gpu.command_buffer();
    let color = ColorBuffer::from_surface(COLOR);
    let depth = DepthBuffer::from_surface(DEPTH);
    let mesh = Mesh::from_native(TRIANGLE);
    let texture = Texture::from_native(CHECKER);
    let mut view = texture.view();
    view.set_address_mode(TextureAddressMode::ClampToEdge);
    let model = Transform::from_matrices(WORLD, NORMAL);
    let camera = Camera::new(CameraDesc::new(Vec3::zero(), Vec3::zero(), PROJECTION));
    let material = Material::new(MaterialDesc::unlit(Rgba8::white()));
    let state = RenderState::new(RenderStateDesc::opaque(Lighting::ambient(fix!(1))));
    let mut prepared = PreparedDraws::new(PART);
    let mut part = prepared.record();
    part.set_state(state.ptr());
    unsafe {
        part.draw_with_entry(
            model.ptr(),
            mesh.ptr(),
            material.ptr(),
            &view,
            VertexEntry::new(336),
        );
    }
    part.finish();
    unsafe {
        commands.upload_program(0, FULL);
        commands.upload_program(336, PATCH);
        commands.upload_scratch(416, PATCH);
    }
    {
        let mut pass = commands.pass(
            color.ptr(),
            depth.ptr(),
            ColorLoad::clear(Rgb565::rgb(8, 8, 24)),
            DepthLoad::clear_far(),
        );
        pass.set_camera(camera.ptr());
        pass.set_state(state.ptr());
        unsafe {
            pass.draw_with_entry(
                model.ptr(),
                mesh.ptr(),
                material.ptr(),
                &view,
                VertexEntry::new(336),
            );
        }
        pass.draw(model.ptr(), mesh.ptr(), material.ptr(), &view);
        unsafe {
            pass.draw_colored_with_entry(
                model.ptr(),
                mesh.ptr(),
                material.ptr(),
                VertexEntry::new(0),
            );
        }
        pass.draw_prepared(prepared.ptr());
    }
    // Replace the driver's resident World and View without touching camera
    // or model handles. The next draw must restore both before executing.
    unsafe {
        commands.upload_scratch(320, PATCH);
        commands.upload_scratch(368, PATCH);
    }
    {
        let mut pass = commands.pass(color.ptr(), depth.ptr(), ColorLoad::load(), DepthLoad::load());
        pass.set_camera(camera.ptr());
        pass.set_state(state.ptr());
        pass.draw(model.ptr(), mesh.ptr(), material.ptr(), &view);
    }
    if EXECUTE_GP {
        gpu.submit(commands);
        commands = gpu.wait();
    }
    halt(COMMANDS.commands.first_sector());
}
