"""Regenerate the camera fixture from the pinned commit in the Benilla reference history.

Set BENILLA_REFERENCE_ROOT or pass --source to select a different Git checkout.
The geometry backend supplies prescribed collision distances to the upstream camera.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tarfile
import tempfile
ROOT=Path(__file__).resolve().parent
REF=ROOT/'reference'
def item(t,mark):
 a=t.index(mark);i=t.index('{',a)+1;n=1
 while n:n+=(t[i]=='{')-(t[i]=='}');i+=1
 return t[a:i]
def main():
 parser = argparse.ArgumentParser(description=__doc__)
 reference = Path(os.environ.get('BENILLA_REFERENCE_ROOT', ROOT.parents[5]/'benilla-reference'))
 parser.add_argument('--source', type=Path, default=reference, help='Git checkout containing the pinned upstream sources')
 parser.add_argument('--output', type=Path, default=ROOT/'reference.json', help='destination for the generated fixture')
 args = parser.parse_args()
 manifest = json.loads((REF/'source.json').read_text())
 sources = {}
 for row in manifest['files']:
  blob = f"{manifest['commit']}:{row['path']}"
  raw = subprocess.check_output(['git', '-C', str(args.source), 'show', blob])
  if hashlib.sha256(raw).hexdigest() != row['sha256']:
   raise SystemExit(f'Unexpected source hash for {blob}')
  sources[row['path']] = raw.decode('utf-8')
 def src(name):return sources['crates/benilla-app/src/player/'+name+'.rs']
 channel=src('camera_channel').split('#[cfg(test)]')[0]
 while channel.rstrip().splitlines()[-1].startswith('///'):channel='\n'.join(channel.rstrip().splitlines()[:-1])+'\n'
 water=src('camera_water').split('#[cfg(test)]')[0]
 dynamics=src('camera_dynamics').split('#[cfg(test)]')[0].replace('use bevy::prelude::*;','use crate::*;').replace('Resource, ','')
 dynamics=dynamics.replace(item(dynamics,'pub(crate) fn on_cvar('),'')
 cam=src('camera');body=sources['crates/benilla-world/src/model_fade.rs']
 pivot=item(cam,'pub(super) struct PivotGlide')+'\n'+item(cam,'impl PivotGlide')
 seat='\n'.join(item(cam,m) for m in ('pub(super) fn seat_on_subject(','pub(super) fn seat_camera('))
 debug=item(seat,'if cam_dump_enabled()');seat=seat.replace(debug,'').replace("benilla_world::collision::WorldCollision<'_, '_>",'crate::WorldCollision').replace('Mut<Transform>','Transform')
 # The only removed effects are ECS transform change tracking and debug printing.
 shell='''#![allow(dead_code,unused_imports)]
use glam::{Vec3,Vec2,Quat,EulerRot};
struct Transform {translation:Vec3,rotation:Quat}
impl Transform {fn bypass_change_detection(&mut self)->&mut Self{self}fn set_changed(&mut self){}}
#[derive(Clone,Copy)]struct Dir3(Vec3);
impl Dir3{const NEG_Y:Self=Self(Vec3::NEG_Y);fn new(v:Vec3)->Result<Self,()>{if v.length()>0.{Ok(Self(v.normalize()))}else{Err(())}}}
struct Hit{distance:f32}struct WorldCollision{fraction:Option<f32>}
impl WorldCollision{fn cast_camera(&self,_:Vec3,m:Vec3,_:bool)->Option<f32>{self.fraction.map(|f|m.length()*f)}fn ray_body(&self,_:Vec3,_:Dir3,_:f32)->Option<Hit>{None}}
mod creature_anim {pub mod move_flags {pub const FORWARD:u32=1;pub const BACKWARD:u32=2;pub const STRAFE_LEFT:u32=4;pub const STRAFE_RIGHT:u32=8;pub const TURN_LEFT:u32=16;pub const TURN_RIGHT:u32=32;pub const FALLING:u32=0x2000;pub const SWIMMING:u32=0x200000;}}
mod player {
'''
 program=shell+'mod camera_channel{'+channel+'}\nmod camera_water{'+water+'}\nmod camera_dynamics{'+dynamics+'}\n'
 program+='''mod view_subject{use crate::*;#[derive(Clone,Copy)]pub struct Remote{pub feet:Vec3,pub pivot_height:f32}impl Remote{pub fn sweep_origin(&self)->Vec3{self.feet}}pub struct ViewSubject{pub remote:Option<Remote>}}
pub mod camera {use crate::*;use super::camera_channel::*;use super::camera_dynamics::*;
pub const CAM_PITCH_LIMIT:f32=89.*std::f32::consts::PI/180.;const CAM_RETURN_RATE:f32=6.;const CAM_PIVOT_SMOOTH_SPEED:f32=1.2;const SELF_FADE_WINDOW:f32=1.8315;const SELF_FADE_HIDE:f32=0.00278;
#[derive(Clone,Copy,Debug,PartialEq,Eq)]pub enum FollowStyle{Never,Smart,Always}
pub mod follow_cmd {pub const RIGHT_MOUSE:u32=1;pub const LEFT_MOUSE:u32=2;pub const FORWARD:u32=16;pub const BACKWARD:u32=32;pub const STRAFE_LEFT:u32=64;pub const STRAFE_RIGHT:u32=128;pub const TURN_LEFT:u32=256;pub const TURN_RIGHT:u32=512;pub const AUTORUN:u32=4096;pub const TRACK:u32=0x100000;pub const FEAR:u32=0x20000000;}
struct Follow;impl Follow{fn advance(&mut self,_:&FollowInput,_:f32,_:f32,_:bool)->Option<f32>{None}}
pub struct FollowInput;
pub struct FlyCam{pub yaw:f32,pub pitch:f32}
pub struct CameraControl{pub distance:f32,pub target_distance:f32,collision_distance:f32,look:Option<()>,freelook:bool,follow:Follow,pivot:PivotGlide,smart_pivot:SmartPivot,terrain_tilt:TerrainTilt,head_bob:HeadBob,clipped:bool,self_fade_alpha:f32,own_model_hidden:bool}
'''
 program+='#[derive(Default)]'+pivot+'\n'+item(body,'pub fn self_model_fade_alpha(')+'\n'+seat
 # Frame wrapper dispatches only source functions, no port implementation.
 program+='''pub fn run(){let mut rig=CameraControl{distance:15.,target_distance:15.,collision_distance:0.,look:None,freelook:false,follow:Follow,pivot:PivotGlide::default(),smart_pivot:SmartPivot::default(),terrain_tilt:TerrainTilt::default(),head_bob:HeadBob::default(),clipped:false,self_fade_alpha:1.,own_model_hidden:false};let mut cam=FlyCam{yaw:0.,pitch:-24f32.to_radians()};let mut pose=Transform{translation:Vec3::ZERO,rotation:Quat::IDENTITY};let mut subject=SubjectState::default();let mut cfg=CameraOptions::default();'''
 zoom=item(src('camera_zoom'),'pub(super) fn apply_zoom_scroll(').replace('pub(super) ','')
 program=program.replace('pub fn run(){',zoom+'\npub fn run(){').replace('const SELF_FADE_WINDOW','const CAM_ZOOM_STEP:f32=1.;const CAM_DIST_MIN:f32=0.;const SELF_FADE_WINDOW')
 cases=[]
 for name in ('walk','pivot','clip','water','smart','zoom','long-frame','bob','tilt'):
  frames=[]
  for i in range(90):
   dt=.016666667 if name!='long-frame' else [0.,.4,1.,.033][i%4]
   f=dict(dt=dt,feet=[0.,0.,0.],height=1.9002692,near=.1,water=None,clip=None,drag=[0.,0.],zoom=0.,flags=0,command=0,speed=0.)
   if name=='walk':f['feet']=[i*.13,i*.015,-i*.07];f['flags']=1;f['command']=16;f['speed']=7.
   if name=='pivot':f['height']=1. if i<15 else (3.5 if i<45 else .83333333)
   if name=='clip':f['clip']=None if i<20 or i>=60 else (.2 if i<40 else .05)
   if name=='water':f['water']=1.5+i*.015
   if name=='smart':f['clip']=.1;f['drag']=[0.,-40.] if i<14 else [0.,-1.]
   if name=='zoom':f['zoom']=15. if i==15 else (-15. if i==65 else 0.)
   if name=='long-frame':f['height']=1.+(i%8)*.4;f['clip']=.2 if i%3==0 else None;f['drag']=[2.,-1.]
   if name=='bob':f['zoom']=15. if i==0 else 0.;f['flags']=1;f['command']=16 if i<65 else 0;f['speed']=7.2
   if name=='tilt':f['flags']=1;f['command']=16;f['speed']=7.;f['feet']=[0.,i*.01,0.]
   frames.append(f)
  cases.append(dict(name=name,frames=frames,bob=name=='bob',tilt=name=='tilt'))
  program+='''{rig=CameraControl{distance:15.,target_distance:15.,collision_distance:0.,look:None,freelook:false,follow:Follow,pivot:PivotGlide::default(),smart_pivot:SmartPivot::default(),terrain_tilt:TerrainTilt::default(),head_bob:HeadBob::default(),clipped:false,self_fade_alpha:1.,own_model_hidden:false};cam=FlyCam{yaw:0.,pitch:-24f32.to_radians()};subject=SubjectState::default();cfg=CameraOptions::default();'''
  program+=f'cfg.bobbing={str(name=="bob").lower()};cfg.terrain_tilt={str(name=="tilt").lower()};\n'
  for f in frames:
   fl=lambda x:f'{x}f32'
   op=lambda x:'None' if x is None else f'Some({fl(x)})'
   program+=f'let dt={fl(f["dt"])};let dx={fl(f["drag"][0])};let dy={fl(f["drag"][1])};let yaw=-dx*0.003;cam.yaw+=yaw;'
   program+='if dx!=0.||dy!=0.{if let Some(d)=rig.smart_pivot.route_pitch(-dy*0.003,yaw,cam.pitch,&subject,rig.clipped,&cfg){cam.pitch=(cam.pitch+d).clamp(-CAM_PITCH_LIMIT,CAM_PITCH_LIMIT);}}'
   program+=f'apply_zoom_scroll({fl(f["zoom"])},dt,&mut rig,15.,8.33);subject=SubjectState{{move_flags:{f["flags"]},command:{f["command"]},speed:{fl(f["speed"])},..Default::default()}};'
   program+=f'let feet=Vec3::from_array({f["feet"]!r});let dyns=DynamicsInput{{options:cfg,smooth_style:FollowStyle::Smart,tracking_style:FollowStyle::Smart,subject,nearclip:{fl(f["near"])},surface_y:{op(f["water"])}}};'
   program+=f'seat_on_subject(dt,0.,feet,feet+Vec3::Y*(2.0277777-1./3.),Some({fl(f["height"])}),&super::view_subject::ViewSubject{{remote:None}},&mut rig,&mut cam,&mut pose,&WorldCollision{{fraction:{op(f["clip"])}}},&FollowInput,&dyns);'
   program+='println!("{:?}",[pose.translation.x,pose.translation.y,pose.translation.z,pose.rotation.x,pose.rotation.y,pose.rotation.z,pose.rotation.w,rig.collision_distance,rig.self_fade_alpha,rig.pivot.probe().0,rig.smart_pivot.bias(),rig.distance].map(f32::to_bits));\n'
  program+='}\n'
 program+='}}}\nfn main(){player::camera::run();}'
 cargo_home = Path(os.environ.get('CARGO_HOME', Path.home()/'.cargo'))
 archive = next((cargo_home/'registry/cache').glob('*/glam-0.30.10.crate'), None)
 if archive is None:
  raise SystemExit('The reference generator requires glam-0.30.10 in the Cargo cache (cargo info glam@0.30.10)')
 if hashlib.sha256(archive.read_bytes()).hexdigest() != '19fc433e8437a212d1b6f1e68c7824af3aed907da60afa994e7f542d18d12aa9':
  raise SystemExit(f'Unexpected glam archive hash for {archive}')
 with tempfile.TemporaryDirectory(prefix='camera-oracle-') as temp:
  d=Path(temp)
  # This exact, hash-verified crates.io archive contains only ordinary files.
  with tarfile.open(archive) as tar:
   tar.extractall(d)
  lib=d/'libglam.rlib';subprocess.run(['rustc','--crate-name','glam','--crate-type','rlib','--edition=2021','--cfg','feature="std"','-C','opt-level=1',str(d/'glam-0.30.10/src/lib.rs'),'-o',str(lib)],check=True)
  (d/'oracle.rs').write_text(program);exe=d/'oracle.exe'
  subprocess.run(['rustc','--edition=2024','--extern','glam='+str(lib),'-A','warnings','-C','opt-level=1',str(d/'oracle.rs'),'-o',str(exe)],check=True)
  lines=iter(subprocess.check_output([str(exe)],text=True).splitlines())
  for case in cases:
   for f in case['frames']:f['expected_bits']=json.loads(next(lines))
  assert next(lines,None)is None
 args.output.write_text(json.dumps(dict(source=manifest,oracle='Frozen original source camera channels + seat_on_subject + seat_camera; injected collision distances; no Myth implementation linked',program_sha256=hashlib.sha256(program.encode()).hexdigest(),cases=cases),indent=2)+'\n', encoding='utf-8')
 print(f'{len(cases)} scenarios / {sum(len(c["frames"])for c in cases)} source updates')
if __name__=='__main__':main()
