//! Port of `references/Celeste.exe.cs.d/Celeste/Pico8/Classic.cs`.
//!
//! The original game is a PICO-8 Lua cartridge wrapped in C#; this module keeps the
//! exact per-tick semantics and draw order of the C# port. Every behavioural constant
//! cites its `Classic.cs` line. It talks to [`super::draw::Framebuffer`] through the
//! [`Host`] trait, which is implemented by `super::emulator::Emulator`.
//!
//! Note on numeric types: vanilla uses C# `float` everywhere in this class (and PICO-8
//! Lua uses 32-bit floats), so `f32` is the faithful representation here. The engine
//! simulation uses `Fx` (AGENTS.md 5.1); this module is a self-contained cartridge
//! whose fixed-step inputs are converted at the boundary and whose arithmetic must
//! match the vanilla floats rather than be requantised to Q16.16.

use std::collections::HashSet;

use crate::pico8::draw::{Framebuffer, PicoAtlas};
use crate::pico8::emulator::{Host, MusicIndex};

/// `Classic.Cloud` (`Classic.cs:9-18`).
#[derive(Debug, Clone, Copy, Default)]
pub struct Cloud {
    pub x: f32,
    pub y: f32,
    pub spd: f32,
    pub w: f32,
}

/// `Classic.Particle` (`Classic.cs:20-33`).
#[derive(Debug, Clone, Copy, Default)]
pub struct Particle {
    pub x: f32,
    pub y: f32,
    pub s: i32,
    pub spd: f32,
    pub off: f32,
    pub c: i32,
}

/// `Classic.DeadParticle` (`Classic.cs:35-44`).
#[derive(Debug, Clone, Copy, Default)]
pub struct DeadParticle {
    pub x: f32,
    pub y: f32,
    pub t: i32,
    pub spd_x: f32,
    pub spd_y: f32,
}

/// `ClassicObject` (`Classic.cs:1121-1261`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Kind {
    #[default]
    Plain,
    Player,
    PlayerSpawn,
    Spring,
    Balloon,
    FallFloor,
    Smoke,
    Fruit,
    FlyFruit,
    Lifeup,
    FakeWall,
    Key,
    Chest,
    Platform,
    Message,
    BigChest,
    Orb,
    Flag,
    RoomTitle,
}

/// Mutable state of one object (`Classic.cs:1121-1261`).
#[derive(Debug, Clone)]
pub struct Obj {
    pub kind: Kind,
    pub collideable: bool,
    pub solids: bool,
    pub spr: f32,
    pub flip_x: bool,
    pub flip_y: bool,
    pub x: f32,
    pub y: f32,
    pub hitbox: [i32; 4], // x, y, w, h
    pub spd_x: f32,
    pub spd_y: f32,
    pub rem_x: f32,
    pub rem_y: f32,
    // player fields
    pub p_jump: bool,
    pub p_dash: bool,
    pub grace: i32,
    pub jbuffer: i32,
    pub djump: i32,
    pub dash_time: i32,
    pub dash_effect_time: i32,
    pub dash_target_x: f32,
    pub dash_target_y: f32,
    pub dash_accel_x: f32,
    pub dash_accel_y: f32,
    pub spr_off: f32,
    pub was_on_ground: bool,
    pub hair: Option<[HairNode; 5]>,
    // player_spawn / spring / balloon / fall_floor / fruit / fly_fruit / lifeup / chest / platform / message / big_chest / flag / room_title
    pub state: i32,
    pub delay: f32,
    pub hide_in: i32,
    pub hide_for: i32,
    pub offset: f32,
    pub start: f32,
    pub timer: f32,
    pub off: f32,
    pub fly: bool,
    pub step: f32,
    pub sfx_delay: f32,
    pub duration: i32,
    pub flash: f32,
    pub dir: f32,
    pub last: f32,
    pub index: f32,
    pub particles: Vec<BigChestParticle>,
    pub score: f32,
    pub show: bool,
}

impl Default for Obj {
    fn default() -> Self {
        Self {
            kind: Kind::Plain,
            collideable: true,
            solids: true,
            spr: 0.0,
            flip_x: false,
            flip_y: false,
            x: 0.0,
            y: 0.0,
            hitbox: [0, 0, 8, 8],
            spd_x: 0.0,
            spd_y: 0.0,
            rem_x: 0.0,
            rem_y: 0.0,
            p_jump: false,
            p_dash: false,
            grace: 0,
            jbuffer: 0,
            djump: 0,
            dash_time: 0,
            dash_effect_time: 0,
            dash_target_x: 0.0,
            dash_target_y: 0.0,
            dash_accel_x: 0.0,
            dash_accel_y: 0.0,
            spr_off: 0.0,
            was_on_ground: false,
            hair: None,
            state: 0,
            delay: 0.0,
            hide_in: 0,
            hide_for: 0,
            offset: 0.0,
            start: 0.0,
            timer: 0.0,
            off: 0.0,
            fly: false,
            step: 0.5,
            sfx_delay: 8.0,
            duration: 0,
            flash: 0.0,
            dir: 0.0,
            last: 0.0,
            index: 0.0,
            particles: Vec::new(),
            score: 0.0,
            show: false,
        }
    }
}

impl Obj {
    fn new(kind: Kind) -> Self {
        Self {
            kind,
            ..Self::default()
        }
    }
}

/// `player_hair.node` (`Classic.cs:313-320`).
#[derive(Debug, Clone, Copy, Default)]
pub struct HairNode {
    pub x: f32,
    pub y: f32,
    pub size: f32,
}

/// `big_chest.particle` (`Classic.cs:942-951`).
#[derive(Debug, Clone, Copy, Default)]
pub struct BigChestParticle {
    pub x: f32,
    pub y: f32,
    pub h: f32,
    pub spd: f32,
}

/// The Classic simulation + renderer.
pub struct Classic {
    pub room_x: i32,
    pub room_y: i32,
    pub objects: Vec<Option<Obj>>,
    pub freeze: i32,
    shake: i32,
    will_restart: bool,
    delay_restart: i32,
    pub got_fruit: HashSet<i32>,
    has_dashed: bool,
    pub sfx_timer: i32,
    has_key: bool,
    pause_player: bool,
    flash_bg: bool,
    music_timer: i32,
    new_bg: bool,
    pub frames: i32,
    seconds: i32,
    minutes: i32,
    pub deaths: i32,
    pub max_djump: i32,
    start_game: bool,
    start_game_flash: i32,
    room_just_loaded: bool,
    clouds: Vec<Cloud>,
    particles: Vec<Particle>,
    dead_particles: Vec<DeadParticle>,
}

impl Classic {
    /// `Classic.Init` (`Classic.cs:1327-1377`).
    pub fn new(host: &mut dyn Host) -> Self {
        let mut c = Self {
            room_x: 0,
            room_y: 0,
            objects: Vec::new(),
            freeze: 0,
            shake: 0,
            will_restart: false,
            delay_restart: 0,
            got_fruit: HashSet::new(),
            has_dashed: false,
            sfx_timer: 0,
            has_key: false,
            pause_player: false,
            flash_bg: false,
            music_timer: 0,
            new_bg: false,
            frames: 0,
            seconds: 0,
            minutes: 0,
            deaths: 0,
            max_djump: 1,
            start_game: false,
            start_game_flash: 0,
            room_just_loaded: false,
            clouds: Vec::new(),
            particles: Vec::new(),
            dead_particles: Vec::new(),
        };
        for _ in 0..=16 {
            c.clouds.push(Cloud {
                x: host.rnd(128.0),
                y: host.rnd(128.0),
                spd: 1.0 + host.rnd(4.0),
                w: 32.0 + host.rnd(32.0),
            });
        }
        for _ in 0..=32 {
            c.particles.push(Particle {
                x: host.rnd(128.0),
                y: host.rnd(128.0),
                s: (host.rnd(5.0) / 4.0).floor() as i32,
                spd: 0.25 + host.rnd(5.0),
                off: host.rnd(1.0),
                c: 6 + (0.5 + host.rnd(1.0)).floor() as i32,
            });
        }
        c.title_screen(host);
        c
    }

    /// `Classic.title_screen` (`Classic.cs:1379-1389`).
    fn title_screen(&mut self, host: &mut dyn Host) {
        self.got_fruit.clear();
        self.frames = 0;
        self.deaths = 0;
        self.max_djump = 1;
        self.start_game = false;
        self.start_game_flash = 0;
        host.music(MusicIndex::Title);
        self.load_room(7, 3, host);
    }

    /// `Classic.begin_game` (`Classic.cs:1391-1400`).
    fn begin_game(&mut self, host: &mut dyn Host) {
        self.frames = 0;
        self.seconds = 0;
        self.minutes = 0;
        self.music_timer = 0;
        self.start_game = false;
        host.music(MusicIndex::Level);
        self.load_room(0, 0, host);
    }

    /// `Classic.level_index` (`Classic.cs:1402-1405`).
    pub fn level_index(&self) -> i32 {
        self.room_x.rem_euclid(8) + self.room_y * 8
    }

    /// `Classic.is_title` (`Classic.cs:1407-1410`).
    pub fn is_title(&self) -> bool {
        self.level_index() == 31
    }

    /// `Classic.psfx` (`Classic.cs:1412-1418`).
    fn psfx(&mut self, num: i32, host: &mut dyn Host) {
        if self.sfx_timer <= 0 {
            host.sfx(num);
        }
    }

    /// `Classic.appr` (`Classic.cs:1859-1866`).
    fn appr(val: f32, target: f32, amount: f32) -> f32 {
        match val.partial_cmp(&target) {
            Some(std::cmp::Ordering::Greater) => (val - amount).max(target),
            _ => (val + amount).min(target),
        }
    }

    /// `Classic.sign` (`Classic.cs:1868-1879`).
    fn sign(v: f32) -> i32 {
        match v.partial_cmp(&0.0) {
            Some(std::cmp::Ordering::Greater) => 1,
            Some(std::cmp::Ordering::Less) => -1,
            _ => 0,
        }
    }

    fn clamp(val: f32, a: f32, b: f32) -> f32 {
        a.max(b.min(val))
    }

    fn maybe(&mut self, host: &mut dyn Host) -> bool {
        host.rnd(1.0) < 0.5
    }

    /// `Classic.tile_at` (`Classic.cs:1911-1914`).
    fn tile_at(&self, x: i32, y: i32, host: &dyn Host) -> i32 {
        host.mget(self.room_x * 16 + x, self.room_y * 16 + y) as i32
    }

    /// `Classic.tile_flag_at` (`Classic.cs:1896-1909`).
    fn tile_flag_at(&self, x: f32, y: f32, w: f32, h: f32, flag: usize, host: &dyn Host) -> bool {
        let i0 = 0.0f32.max((x / 8.0).floor()) as i32;
        let i1 = 15.0f32.min((x + w - 1.0) / 8.0) as i32;
        let j0 = 0.0f32.max((y / 8.0).floor()) as i32;
        let j1 = 15.0f32.min((y + h - 1.0) / 8.0) as i32;
        for i in i0..=i1 {
            for j in j0..=j1 {
                if PicoAtlas::fget(self.tile_at(i, j, host) as usize, flag) {
                    return true;
                }
            }
        }
        false
    }

    fn solid_at(&self, x: f32, y: f32, w: f32, h: f32, host: &dyn Host) -> bool {
        self.tile_flag_at(x, y, w, h, 0, host)
    }

    fn ice_at(&self, x: f32, y: f32, w: f32, h: f32, host: &dyn Host) -> bool {
        self.tile_flag_at(x, y, w, h, 4, host)
    }

    /// `Classic.spikes_at` (`Classic.cs:1916-1942`). The parameter list mirrors
    /// the vanilla function.
    #[allow(clippy::too_many_arguments)]
    pub fn spikes_at(
        &self,
        x: f32,
        y: f32,
        w: i32,
        h: i32,
        xspd: f32,
        yspd: f32,
        host: &dyn Host,
    ) -> bool {
        let i0 = 0.0f32.max((x / 8.0).floor()) as i32;
        let i1 = 15.0f32.min((x + w as f32 - 1.0) / 8.0) as i32;
        let j0 = 0.0f32.max((y / 8.0).floor()) as i32;
        let j1 = 15.0f32.min((y + h as f32 - 1.0) / 8.0) as i32;
        for i in i0..=i1 {
            for j in j0..=j1 {
                let num = self.tile_at(i, j, host);
                if num == 17
                    && ((y + h as f32 - 1.0).rem_euclid(8.0) >= 6.0
                        || y + h as f32 == (j * 8 + 8) as f32)
                    && yspd >= 0.0
                {
                    return true;
                }
                if num == 27 && y.rem_euclid(8.0) <= 2.0 && yspd <= 0.0 {
                    return true;
                }
                if num == 43 && x.rem_euclid(8.0) <= 2.0 && xspd <= 0.0 {
                    return true;
                }
                if num == 59
                    && ((x + w as f32 - 1.0).rem_euclid(8.0) >= 6.0
                        || x + w as f32 == (i * 8 + 8) as f32)
                    && xspd >= 0.0
                {
                    return true;
                }
            }
        }
        false
    }

    /// `ClassicObject.collide<T>` (`Classic.cs:1185-1196`).
    pub fn collide(
        objs: &[Option<Obj>],
        self_idx: usize,
        kind: Kind,
        ox: i32,
        oy: i32,
    ) -> Option<usize> {
        let me = objs.get(self_idx)?.as_ref()?;
        let (x, y, hx, hy, hw, hh) = (
            me.x,
            me.y,
            me.hitbox[0],
            me.hitbox[1],
            me.hitbox[2],
            me.hitbox[3],
        );
        for (i, obj) in objs.iter().enumerate() {
            let Some(o) = obj else { continue };
            if o.kind != kind || i == self_idx || !o.collideable {
                continue;
            }
            let (ox0, oy0, ow, oh) = (o.hitbox[0], o.hitbox[1], o.hitbox[2], o.hitbox[3]);
            if o.x + ox0 as f32 + ow as f32 > x + hx as f32 + ox as f32
                && o.y + oy0 as f32 + oh as f32 > y + hy as f32 + oy as f32
                && (o.x + ox0 as f32) < x + hx as f32 + hw as f32 + ox as f32
                && (o.y + oy0 as f32) < y + hy as f32 + hh as f32 + oy as f32
            {
                return Some(i);
            }
        }
        None
    }

    pub fn check(objs: &[Option<Obj>], self_idx: usize, kind: Kind, ox: i32, oy: i32) -> bool {
        Self::collide(objs, self_idx, kind, ox, oy).is_some()
    }

    /// `ClassicObject.is_solid` (`Classic.cs:1167-1178`).
    fn is_solid(&self, idx: usize, ox: i32, oy: i32, host: &dyn Host) -> bool {
        let o = self.objects[idx].as_ref().expect("object exists");
        if oy > 0
            && !Self::check(&self.objects, idx, Kind::Platform, ox, 0)
            && Self::check(&self.objects, idx, Kind::Platform, ox, oy)
        {
            return true;
        }
        let x = o.x + o.hitbox[0] as f32 + ox as f32;
        let y = o.y + o.hitbox[1] as f32 + oy as f32;
        if !self.solid_at(x, y, o.hitbox[2] as f32, o.hitbox[3] as f32, host)
            && !Self::check(&self.objects, idx, Kind::FallFloor, ox, oy)
        {
            return Self::check(&self.objects, idx, Kind::FakeWall, ox, oy);
        }
        true
    }

    fn is_ice(&self, idx: usize, ox: i32, oy: i32, host: &dyn Host) -> bool {
        let o = self.objects[idx].as_ref().expect("object exists");
        let x = o.x + o.hitbox[0] as f32 + ox as f32;
        let y = o.y + o.hitbox[1] as f32 + oy as f32;
        self.ice_at(x, y, o.hitbox[2] as f32, o.hitbox[3] as f32, host)
    }

    /// `ClassicObject.move_x` / `move_y` (`Classic.cs:1216-1260`).
    fn move_obj(&mut self, idx: usize, ox: f32, oy: f32, host: &dyn Host) {
        self.objects[idx].as_mut().expect("object exists").rem_x += ox;
        let num_x = (self.objects[idx].as_ref().unwrap().rem_x + 0.5).floor() as i32;
        self.objects[idx].as_mut().unwrap().rem_x -= num_x as f32;
        self.move_x(idx, num_x, 0, host);

        self.objects[idx].as_mut().expect("object exists").rem_y += oy;
        let num_y = (self.objects[idx].as_ref().unwrap().rem_y + 0.5).floor() as i32;
        self.objects[idx].as_mut().unwrap().rem_y -= num_y as f32;
        self.move_y(idx, num_y, host);
    }

    fn move_x(&mut self, idx: usize, amount: i32, start: i32, host: &dyn Host) {
        let solids = self.objects[idx].as_ref().unwrap().solids;
        if solids {
            let dir = Self::sign(amount as f32);
            let mut i = start;
            while (i as f32) <= (amount as f32).abs() {
                if !self.is_solid(idx, dir, 0, host) {
                    self.objects[idx].as_mut().unwrap().x += dir as f32;
                } else {
                    let o = self.objects[idx].as_mut().unwrap();
                    o.spd_x = 0.0;
                    o.rem_x = 0.0;
                    break;
                }
                i += 1;
            }
        } else {
            self.objects[idx].as_mut().unwrap().x += amount as f32;
        }
    }

    fn move_y(&mut self, idx: usize, amount: i32, host: &dyn Host) {
        let solids = self.objects[idx].as_ref().unwrap().solids;
        if solids {
            let dir = Self::sign(amount as f32);
            let mut i = 0;
            while (i as f32) <= (amount as f32).abs() {
                if !self.is_solid(idx, 0, dir, host) {
                    self.objects[idx].as_mut().unwrap().y += dir as f32;
                } else {
                    let o = self.objects[idx].as_mut().unwrap();
                    o.spd_y = 0.0;
                    o.rem_y = 0.0;
                    break;
                }
                i += 1;
            }
        } else {
            self.objects[idx].as_mut().unwrap().y += amount as f32;
        }
    }

    /// `Classic.init_object` (`Classic.cs:1456-1467`).
    fn init_object(
        &mut self,
        mut obj: Obj,
        x: f32,
        y: f32,
        tile: Option<i32>,
        host: &mut dyn Host,
    ) -> usize {
        if let Some(t) = tile {
            obj.spr = t as f32;
        }
        obj.x = x as i32 as f32;
        obj.y = y as i32 as f32;
        self.init_obj_fields(&mut obj, host);
        self.objects.push(Some(obj));
        self.objects.len() - 1
    }

    fn init_obj_fields(&mut self, obj: &mut Obj, host: &mut dyn Host) {
        match obj.kind {
            Kind::Player => {
                obj.spr = 1.0; // Classic.cs:75
                obj.djump = self.max_djump; // :76
                obj.hitbox = [1, 3, 6, 5]; // :77
            }
            Kind::PlayerSpawn => {
                obj.spr = 3.0; // :376
                obj.start = obj.y; // target.Y
                obj.y = 128.0; // :378
                obj.spd_y = -4.0; // :379
                obj.state = 0;
                obj.delay = 0.0;
                obj.solids = false; // :382
                obj.hair = Some(Self::new_hair(obj.x, obj.y)); // :383
                host.sfx(4); // :384
            }
            Kind::Balloon => {
                obj.offset = host.rnd(1.0); // :505
                obj.start = obj.y; // :506
                obj.hitbox = [-1, -1, 10, 10]; // :507
            }
            Kind::Smoke => {
                obj.spr = 29.0; // :609
                obj.spd_y = -0.1; // :610
                obj.spd_x = 0.3 + host.rnd(0.2); // :611
                obj.x += -1.0 + host.rnd(2.0); // :612
                obj.y += -1.0 + host.rnd(2.0); // :613
                obj.flip_x = self.maybe(host); // :614
                obj.flip_y = self.maybe(host); // :615
                obj.solids = false; // :616
            }
            Kind::Fruit => {
                obj.spr = 26.0; // :638
                obj.start = obj.y; // :639
                obj.off = 0.0; // :640
            }
            Kind::FlyFruit => {
                obj.start = obj.y; // :674
                obj.solids = false; // :675
                obj.step = 0.5; // :667
                obj.sfx_delay = 8.0; // :669
            }
            Kind::Lifeup => {
                obj.spd_y = -0.25; // :748
                obj.duration = 30; // :749
                obj.x -= 2.0; // :750
                obj.y -= 4.0; // :751
                obj.flash = 0.0; // :752
                obj.solids = false; // :753
            }
            Kind::Chest => {
                obj.x -= 4.0; // :834
                obj.start = obj.x; // :835
                obj.timer = 20.0; // :836
            }
            Kind::Platform => {
                obj.x -= 4.0; // :865
                obj.solids = false; // :866
                obj.hitbox[2] = 16; // :867
                obj.last = obj.x; // :868
            }
            Kind::BigChest => {
                obj.hitbox[2] = 16; // :962
            }
            Kind::Orb => {
                obj.spd_y = -4.0; // :1026
                obj.solids = false; // :1027
            }
            Kind::Flag => {
                obj.x += 5.0; // :1062
                obj.score = self.got_fruit.len() as f32; // :1063
            }
            Kind::RoomTitle => {
                obj.delay = 5.0; // :1091
            }
            _ => {}
        }
    }

    fn new_hair(x: f32, y: f32) -> [HairNode; 5] {
        core::array::from_fn(|i| HairNode {
            x,
            y,
            size: 1.0f32.max(2.0f32.min((3 - i) as f32)), // Classic.cs:338
        })
    }

    /// `Classic.destroy_object` (`Classic.cs:1469-1476`).
    fn destroy_object(&mut self, idx: usize) {
        if idx < self.objects.len() {
            self.objects[idx] = None;
        }
    }

    fn destroy_ptr(&mut self, kind: Kind, x: f32, y: f32) {
        if let Some(idx) = self.objects.iter().position(|o| {
            o.as_ref()
                .is_some_and(|o| o.kind == kind && o.x == x && o.y == y)
        }) {
            self.objects[idx] = None;
        }
    }

    /// `Classic.kill_player` (`Classic.cs:1478-1499`).
    fn kill_player(&mut self, idx: usize, host: &mut dyn Host) {
        self.sfx_timer = 12; // :1480
        host.sfx(0); // :1481
        self.deaths += 1; // :1482
        self.shake = 10; // :1483
        let (x, y) = {
            let o = self.objects[idx].as_ref().unwrap();
            (o.x, o.y)
        };
        self.destroy_object(idx); // :1484
        self.dead_particles.clear(); // :1486
        for i in 0..=7 {
            let num = i as f32 / 8.0; // :1489
            self.dead_particles.push(DeadParticle {
                x: x + 4.0,
                y: y + 4.0,
                t: 10,
                spd_x: host.cos(num) * 3.0,
                spd_y: host.sin(num + 0.5) * 3.0,
            });
        }
        self.restart_room(); // :1498
    }

    fn restart_room(&mut self) {
        self.will_restart = true; // :1503
        self.delay_restart = 15; // :1504
    }

    /// `Classic.next_room` (`Classic.cs:1507-1533`).
    fn next_room(&mut self, host: &mut dyn Host) {
        match (self.room_x, self.room_y) {
            (2, 1) => host.music(MusicIndex::Sfx61),
            (3, 1) => host.music(MusicIndex::Mus02),
            (4, 2) => host.music(MusicIndex::Sfx61),
            (5, 3) => host.music(MusicIndex::Sfx61),
            _ => {}
        }
        if self.room_x == 7 {
            self.load_room(0, self.room_y + 1, host);
        } else {
            self.load_room(self.room_x + 1, self.room_y, host);
        }
    }

    /// `Classic.load_room` (`Classic.cs:1535-1618`).
    pub fn load_room(&mut self, x: i32, y: i32, host: &mut dyn Host) {
        self.room_just_loaded = true; // :1537
        self.has_dashed = false; // :1538
        self.has_key = false; // :1539
        self.objects.fill(None); // :1540-1543
        self.room_x = x;
        self.room_y = y;
        let room_level = self.level_index();
        for j in 0..=15 {
            for k in 0..=15 {
                let num = host.mget(x * 16 + k, y * 16 + j) as i32;
                let kind = match num {
                    11 | 12 => {
                        let idx = self.init_object(
                            Obj::new(Kind::Platform),
                            (k * 8) as f32,
                            (j * 8) as f32,
                            Some(num),
                            host,
                        );
                        self.objects[idx].as_mut().unwrap().dir =
                            if num == 11 { -1.0 } else { 1.0 };
                        continue;
                    }
                    1 => Kind::PlayerSpawn,
                    18 => Kind::Spring,
                    22 => Kind::Balloon,
                    23 => Kind::FallFloor,
                    86 => Kind::Message,
                    96 => Kind::BigChest,
                    118 => Kind::Flag,
                    _ => {
                        if self.got_fruit.contains(&(1 + room_level)) {
                            continue;
                        }
                        match num {
                            26 => Kind::Fruit,
                            28 => Kind::FlyFruit,
                            64 => Kind::FakeWall,
                            8 => Kind::Key,
                            20 => Kind::Chest,
                            _ => continue,
                        }
                    }
                };
                self.init_object(
                    Obj::new(kind),
                    (k * 8) as f32,
                    (j * 8) as f32,
                    Some(num),
                    host,
                );
            }
        }
        if !self.is_title() {
            self.init_object(Obj::new(Kind::RoomTitle), 0.0, 0.0, None, host);
        }
    }

    /// `Classic.Update` (`Classic.cs:1620-1718`).
    pub fn update(&mut self, host: &mut dyn Host) {
        self.frames = (self.frames + 1) % 30; // :1622
        if self.frames == 0 && self.level_index() < 30 {
            self.seconds = (self.seconds + 1) % 60; // :1625
            if self.seconds == 0 {
                self.minutes += 1; // :1628
            }
        }
        if self.music_timer > 0 {
            self.music_timer -= 1;
            if self.music_timer <= 0 {
                host.music(MusicIndex::Mus03); // :1636
            }
        }
        if self.sfx_timer > 0 {
            self.sfx_timer -= 1; // :1641
        }
        if self.freeze > 0 {
            self.freeze -= 1;
            return;
        }
        if self.shake > 0 && host.screen_shake() != crate::settings::ScreenShake::Off {
            self.shake -= 1; // :1650
            host.camera(0.0, 0.0); // :1651
            if self.shake > 0 {
                if host.screen_shake() == crate::settings::ScreenShake::Full {
                    let sx = -2.0 + host.rnd(5.0); // :1656
                    let sy = -2.0 + host.rnd(5.0);
                    host.camera(sx, sy);
                } else {
                    let sx = -1.0 + host.rnd(3.0); // :1660
                    let sy = -1.0 + host.rnd(3.0);
                    host.camera(sx, sy);
                }
            }
        }
        if self.will_restart && self.delay_restart > 0 {
            self.delay_restart -= 1;
            if self.delay_restart <= 0 {
                self.will_restart = true;
                self.load_room(self.room_x, self.room_y, host);
            }
        }
        self.room_just_loaded = false;
        let mut resume = 0usize;
        loop {
            let mut i = resume;
            resume = self.objects.len();
            while i < self.objects.len() {
                if let Some(obj) = self.objects[i].as_ref() {
                    let (ox, oy) = (obj.spd_x, obj.spd_y);
                    self.move_obj(i, ox, oy, host); // :1684
                    self.update_object(i, host); // :1685
                    if self.room_just_loaded {
                        self.room_just_loaded = false;
                        resume = i;
                        break;
                    }
                }
                i += 1;
            }
            self.objects.retain(|o| o.is_some()); // :1694-1697
            if resume == self.objects.len() {
                break;
            }
        }
        if !self.is_title() {
            return;
        }
        if !self.start_game && (host.btn(4) || host.btn(5)) {
            host.music(MusicIndex::None);
            self.start_game_flash = 50;
            self.start_game = true;
            host.sfx(38);
        }
        if self.start_game {
            self.start_game_flash -= 1;
            if self.start_game_flash <= -30 {
                self.begin_game(host);
            }
        }
    }

    /// One `ClassicObject.update` dispatch (delegates to the per-class methods below).
    fn update_object(&mut self, idx: usize, host: &mut dyn Host) {
        let kind = self.objects[idx].as_ref().unwrap().kind;
        match kind {
            Kind::Player => self.update_player(idx, host),
            Kind::PlayerSpawn => self.update_player_spawn(idx, host),
            Kind::Spring => self.update_spring(idx, host),
            Kind::Balloon => self.update_balloon(idx, host),
            Kind::FallFloor => self.update_fall_floor(idx, host),
            Kind::Smoke => self.update_smoke(idx),
            Kind::Fruit => self.update_fruit(idx, host),
            Kind::FlyFruit => self.update_fly_fruit(idx, host),
            Kind::Lifeup => self.update_lifeup(idx),
            Kind::FakeWall => self.update_fake_wall(idx, host),
            Kind::Key => self.update_key(idx, host),
            Kind::Chest => self.update_chest(idx, host),
            Kind::Platform => self.update_platform(idx),
            _ => {}
        }
    }

    /// `player.update` (`Classic.cs:80-297`).
    fn update_player(&mut self, idx: usize, host: &mut dyn Host) {
        if self.pause_player {
            return;
        }
        let num = if host.btn(1) {
            1
        } else if host.btn(0) {
            -1
        } else {
            0
        };
        let (sx, sy, sbx, sby, sbw, sbh, spsx, spsy, y) = {
            let sp = self.objects[idx].as_ref().unwrap();
            (
                sp.x,
                sp.y,
                sp.hitbox[0],
                sp.hitbox[1],
                sp.hitbox[2],
                sp.hitbox[3],
                sp.spd_x,
                sp.spd_y,
                sp.y,
            )
        };
        let spikes = self.spikes_at(sx + sbx as f32, sy + sby as f32, sbw, sbh, spsx, spsy, host);
        if spikes || y > 128.0 {
            self.kill_player(idx, host);
            return;
        }
        let flag2 = self.is_solid(idx, 0, 1, host);
        let flag3 = self.is_ice(idx, 0, 1, host);
        let was_on_ground = self.objects[idx].as_ref().unwrap().was_on_ground;
        let (x, y) = {
            let o = self.objects[idx].as_ref().unwrap();
            (o.x, o.y)
        };
        if flag2 && !was_on_ground {
            self.init_object(Obj::new(Kind::Smoke), x, y + 4.0, None, host);
        }

        let jump_pressed = host.btn(4);
        let dash_pressed = host.btn(5);
        let (_num2, flag4, ograce, odjump) = {
            let o = self.objects[idx].as_mut().unwrap();
            let num2 = jump_pressed && !o.p_jump;
            o.p_jump = jump_pressed;
            if num2 {
                o.jbuffer = 4;
            } else if o.jbuffer > 0 {
                o.jbuffer -= 1;
            }
            let flag4 = dash_pressed && !o.p_dash;
            o.p_dash = dash_pressed;
            (num2, flag4, o.grace, o.djump)
        };
        let max_djump = self.max_djump;
        if flag2 && odjump < max_djump {
            self.psfx(54, host);
        }
        {
            let o = self.objects[idx].as_mut().unwrap();
            if flag2 {
                o.grace = 6;
                if odjump < max_djump {
                    o.djump = max_djump;
                }
            } else if ograce > 0 {
                o.grace -= 1;
            }
            o.dash_effect_time -= 1;
        }
        let dash_time = self.objects[idx].as_ref().unwrap().dash_time;
        if dash_time > 0 {
            let (ox, oy, dtx, dty, dax, day) = {
                let o = self.objects[idx].as_ref().unwrap();
                (
                    o.x,
                    o.y,
                    o.dash_target_x,
                    o.dash_target_y,
                    o.dash_accel_x,
                    o.dash_accel_y,
                )
            };
            self.init_object(Obj::new(Kind::Smoke), ox, oy, None, host);
            let o = self.objects[idx].as_mut().unwrap();
            o.dash_time -= 1;
            o.spd_x = Self::appr(o.spd_x, dtx, dax);
            o.spd_y = Self::appr(o.spd_y, dty, day);
        } else {
            let num3 = 1;
            let mut amount = 0.6;
            let amount2 = 0.15;
            if !flag2 {
                amount = 0.4;
            } else if flag3 {
                amount = 0.05;
            }
            let o = self.objects[idx].as_mut().unwrap();
            if o.spd_x.abs() > num3 as f32 {
                o.spd_x = Self::appr(o.spd_x, Self::sign(o.spd_x) as f32 * num3 as f32, amount2);
            } else {
                o.spd_x = Self::appr(o.spd_x, num as f32 * num3 as f32, amount);
            }
            if o.spd_x != 0.0 {
                o.flip_x = o.spd_x < 0.0;
            }
            let mut target = 2.0;
            let mut num4 = 0.21;
            let (spd_y, px, py) = (o.spd_y, o.x, o.y);
            if spd_y.abs() <= 0.15 {
                num4 *= 0.5;
            }
            let wall_solid = self.is_solid(idx, num, 0, host);
            let wall_ice = self.is_ice(idx, num, 0, host);
            if num != 0 && wall_solid && !wall_ice {
                target = 0.4;
                if host.rnd(10.0) < 2.0 {
                    self.init_object(Obj::new(Kind::Smoke), px + (num * 6) as f32, py, None, host);
                }
            }
            let o = self.objects[idx].as_mut().unwrap();
            if !flag2 {
                o.spd_y = Self::appr(o.spd_y, target, num4);
            }
            if o.jbuffer > 0 {
                if o.grace > 0 {
                    self.psfx(1, host);
                    let o = self.objects[idx].as_mut().unwrap();
                    o.jbuffer = 0;
                    o.grace = 0;
                    o.spd_y = -2.0;
                    let (jx, jy) = (o.x, o.y);
                    self.init_object(Obj::new(Kind::Smoke), jx, jy + 4.0, None, host);
                } else {
                    let num5 = if self.is_solid(idx, -3, 0, host) {
                        -1
                    } else if self.is_solid(idx, 3, 0, host) {
                        1
                    } else {
                        0
                    };
                    if num5 != 0 {
                        self.psfx(2, host);
                        let o = self.objects[idx].as_mut().unwrap();
                        o.jbuffer = 0;
                        o.spd_y = -2.0;
                        o.spd_x = -num5 as f32 * (num3 + 1) as f32;
                        let (jx, jy) = (o.x, o.y);
                        if !self.is_ice(idx, num5 * 3, 0, host) {
                            self.init_object(
                                Obj::new(Kind::Smoke),
                                jx + (num5 * 6) as f32,
                                jy,
                                None,
                                host,
                            );
                        }
                    }
                }
            }
            let o = self.objects[idx].as_mut().unwrap();
            let num6 = 5.0;
            let num7 = num6 * 0.70710677;
            let djump = o.djump;
            if flag4 && djump > 0 {
                let (ox, oy) = (o.x, o.y);
                let facing = if o.flip_x { -1 } else { 1 };
                self.init_object(Obj::new(Kind::Smoke), ox, oy, None, host);
                let o = self.objects[idx].as_mut().unwrap();
                o.djump -= 1;
                o.dash_time = 4;
                self.has_dashed = true;
                o.dash_effect_time = 10;
                let num8 = host.dash_dir_x(facing);
                let num9 = host.dash_dir_y(facing);
                if num8 != 0 && num9 != 0 {
                    o.spd_x = num8 as f32 * num7;
                    o.spd_y = num9 as f32 * num7;
                } else if num8 != 0 {
                    o.spd_x = num8 as f32 * num6;
                    o.spd_y = 0.0;
                } else if num9 != 0 {
                    o.spd_x = 0.0;
                    o.spd_y = num9 as f32 * num6;
                } else {
                    o.spd_x = facing as f32;
                    o.spd_y = 0.0;
                }
                let (sx, sy) = (o.spd_x, o.spd_y);
                self.psfx(3, host);
                self.freeze = 2;
                self.shake = 6;
                let o = self.objects[idx].as_mut().unwrap();
                o.dash_target_x = 2.0 * Self::sign(sx) as f32;
                o.dash_target_y = 2.0 * Self::sign(sy) as f32;
                o.dash_accel_x = 1.5;
                o.dash_accel_y = 1.5;
                if o.spd_y < 0.0 {
                    o.dash_target_y *= 0.75;
                }
                if o.spd_y != 0.0 {
                    o.dash_accel_x *= 0.70710677;
                }
                if o.spd_x != 0.0 {
                    o.dash_accel_y *= 0.70710677;
                }
            } else if flag4 && djump <= 0 {
                let (ox, oy) = (o.x, o.y);
                self.psfx(9, host);
                self.init_object(Obj::new(Kind::Smoke), ox, oy, None, host);
            }
        }
        let ground_solid = self.is_solid(idx, num, 0, host);
        let level_index = self.level_index();
        let o = self.objects[idx].as_mut().unwrap();
        o.spr_off += 0.25;
        o.spr = if !flag2 {
            if ground_solid { 5.0 } else { 3.0 }
        } else if host.btn(3) {
            6.0
        } else if host.btn(2) {
            7.0
        } else if o.spd_x == 0.0 || (!host.btn(0) && !host.btn(1)) {
            1.0
        } else {
            1.0 + o.spr_off % 4.0
        };
        let oy = o.y;
        if oy < -4.0 && level_index < 30 {
            self.next_room(host);
        } else {
            o.was_on_ground = flag2;
        }
    }

    /// `player_spawn.update` (`Classic.cs:387-426`).
    fn update_player_spawn(&mut self, idx: usize, host: &mut dyn Host) {
        let state = self.objects[idx].as_ref().unwrap().state;
        if state == 0 {
            let (y, start) = {
                let o = self.objects[idx].as_ref().unwrap();
                (o.y, o.start)
            };
            if y < start + 16.0 {
                let o = self.objects[idx].as_mut().unwrap();
                o.state = 1;
                o.delay = 3.0;
            }
        } else if state == 1 {
            let o = self.objects[idx].as_mut().unwrap();
            o.spd_y += 0.5;
            if o.spd_y > 0.0 && o.delay > 0.0 {
                o.spd_y = 0.0;
                o.delay -= 1.0;
            }
            if o.spd_y > 0.0 && o.y > o.start {
                let (x, start) = (o.x, o.start);
                let o = self.objects[idx].as_mut().unwrap();
                o.y = start;
                o.spd_x = 0.0;
                o.spd_y = 0.0;
                o.state = 2;
                o.delay = 5.0;
                self.shake = 5;
                self.init_object(Obj::new(Kind::Smoke), x, start + 4.0, None, host);
                host.sfx(5);
            }
        } else if state == 2 {
            let o = self.objects[idx].as_mut().unwrap();
            o.delay -= 1.0;
            o.spr = 6.0;
            if o.delay < 0.0 {
                let (x, y, hair) = (o.x, o.y, o.hair);
                self.destroy_object(idx);
                let p = self.init_object(Obj::new(Kind::Player), x, y, None, host);
                self.objects[p].as_mut().unwrap().hair = hair;
            }
        }
    }

    /// `spring.update` (`Classic.cs:443-491`).
    fn update_spring(&mut self, idx: usize, host: &mut dyn Host) {
        let (hide_for, spr, delay, hide_in) = {
            let o = self.objects[idx].as_ref().unwrap();
            (o.hide_for, o.spr, o.delay, o.hide_in)
        };
        if hide_for > 0 {
            let o = self.objects[idx].as_mut().unwrap();
            o.hide_for -= 1;
            if o.hide_for <= 0 {
                o.spr = 18.0;
                o.delay = 0.0;
            }
        } else if spr == 18.0 {
            let pidx = Self::collide(&self.objects, idx, Kind::Player, 0, 0);
            if let Some(pidx) = pidx {
                let pspd_y = self.objects[pidx].as_ref().unwrap().spd_y;
                if pspd_y >= 0.0 {
                    let (x, y) = {
                        let o = self.objects[idx].as_mut().unwrap();
                        o.spr = 19.0;
                        o.delay = 10.0;
                        (o.x, o.y)
                    };
                    let p = self.objects[pidx].as_mut().unwrap();
                    p.y = y - 4.0;
                    p.spd_x *= 0.2;
                    p.spd_y = -3.0;
                    p.djump = self.max_djump;
                    self.init_object(Obj::new(Kind::Smoke), x, y, None, host);
                    if let Some(ff) = Self::collide(&self.objects, idx, Kind::FallFloor, 0, 1) {
                        self.break_fall_floor(ff, host);
                    }
                    self.psfx(8, host);
                }
            }
        } else if delay > 0.0 {
            let o = self.objects[idx].as_mut().unwrap();
            o.delay -= 1.0;
            if o.delay <= 0.0 {
                o.spr = 18.0;
            }
        }
        if hide_in > 0 {
            let o = self.objects[idx].as_mut().unwrap();
            o.hide_in -= 1;
            if o.hide_in <= 0 {
                o.hide_for = 60;
                o.spr = 0.0;
            }
        }
    }

    /// `balloon.update` (`Classic.cs:510-536`).
    fn update_balloon(&mut self, idx: usize, host: &mut dyn Host) {
        let spr = self.objects[idx].as_ref().unwrap().spr;
        if spr == 22.0 {
            let (offset, start) = {
                let o = self.objects[idx].as_mut().unwrap();
                o.offset += 0.01;
                (o.offset, o.start)
            };
            let y = start + host.sin(offset) * 2.0;
            self.objects[idx].as_mut().unwrap().y = y;
            let pidx = Self::collide(&self.objects, idx, Kind::Player, 0, 0);
            let x = self.objects[idx].as_ref().unwrap().x;
            if let Some(pidx) = pidx
                && self.objects[pidx].as_ref().unwrap().djump < self.max_djump
            {
                self.psfx(6, host);
                self.init_object(Obj::new(Kind::Smoke), x, y, None, host);
                self.objects[pidx].as_mut().unwrap().djump = self.max_djump;
                let o = self.objects[idx].as_mut().unwrap();
                o.spr = 0.0;
                o.timer = 60.0;
            }
        } else if self.objects[idx].as_ref().unwrap().timer > 0.0 {
            self.objects[idx].as_mut().unwrap().timer -= 1.0;
        } else {
            self.psfx(7, host);
            let (x, y) = {
                let o = self.objects[idx].as_mut().unwrap();
                o.spr = 22.0;
                (o.x, o.y)
            };
            self.init_object(Obj::new(Kind::Smoke), x, y, None, host);
        }
    }

    /// `Classic.break_fall_floor` (`Classic.cs:1440-1454`).
    fn break_fall_floor(&mut self, idx: usize, host: &mut dyn Host) {
        if self.objects[idx].as_ref().unwrap().state != 0 {
            return;
        }
        self.psfx(15, host);
        let (x, y) = {
            let o = self.objects[idx].as_mut().unwrap();
            o.state = 1;
            o.delay = 15.0;
            (o.x, o.y)
        };
        self.init_object(Obj::new(Kind::Smoke), x, y, None, host);
        if let Some(s) = Self::collide(&self.objects, idx, Kind::Spring, 0, -1) {
            self.objects[s].as_mut().unwrap().hide_in = 15; // break_spring
        }
    }

    /// `fall_floor.update` (`Classic.cs:556-586`).
    fn update_fall_floor(&mut self, idx: usize, host: &mut dyn Host) {
        let state = self.objects[idx].as_ref().unwrap().state;
        if state == 0 {
            if Self::check(&self.objects, idx, Kind::Player, 0, -1)
                || Self::check(&self.objects, idx, Kind::Player, -1, 0)
                || Self::check(&self.objects, idx, Kind::Player, 1, 0)
            {
                self.break_fall_floor(idx, host);
            }
        } else if state == 1 {
            let o = self.objects[idx].as_mut().unwrap();
            o.delay -= 1.0;
            if o.delay <= 0.0 {
                o.state = 2;
                o.delay = 60.0;
                o.collideable = false;
            }
        } else if state == 2 {
            let o = self.objects[idx].as_mut().unwrap();
            o.delay -= 1.0;
            let (x, y, delay) = (o.x, o.y, o.delay);
            if delay <= 0.0 && !Self::check(&self.objects, idx, Kind::Player, 0, 0) {
                self.psfx(7, host);
                let o = self.objects[idx].as_mut().unwrap();
                o.state = 0;
                o.collideable = true;
                self.init_object(Obj::new(Kind::Smoke), x, y, None, host);
            }
        }
    }

    /// `smoke.update` (`Classic.cs:619-626`).
    fn update_smoke(&mut self, idx: usize) {
        let o = self.objects[idx].as_mut().unwrap();
        o.spr += 0.2;
        if o.spr >= 32.0 {
            self.objects[idx] = None;
        }
    }

    fn pick_fruit(&mut self, pidx: usize, x: f32, y: f32, host: &mut dyn Host) -> bool {
        if Self::collide(&self.objects, pidx, Kind::Player, 0, 0).is_none() {
            return false;
        }
        self.objects[pidx].as_mut().unwrap().djump = self.max_djump;
        self.sfx_timer = 20;
        host.sfx(13);
        self.got_fruit.insert(1 + self.level_index());
        self.init_object(Obj::new(Kind::Lifeup), x, y, None, host);
        self.objects[pidx] = None;
        true
    }

    /// `fruit.update` (`Classic.cs:643-658`).
    fn update_fruit(&mut self, idx: usize, host: &mut dyn Host) {
        let (x, y) = {
            let o = self.objects[idx].as_mut().unwrap();
            (o.x, o.y)
        };
        if self.pick_fruit(idx, x, y, host) {
            return;
        }
        let o = self.objects[idx].as_mut().unwrap();
        o.off += 1.0;
        o.y = o.start + host.sin(o.off / 40.0) * 2.5;
    }

    /// `fly_fruit.update` (`Classic.cs:678-717`).
    fn update_fly_fruit(&mut self, idx: usize, host: &mut dyn Host) {
        let fly = self.objects[idx].as_ref().unwrap().fly;
        if fly {
            let o = self.objects[idx].as_mut().unwrap();
            if o.sfx_delay > 0.0 {
                o.sfx_delay -= 1.0;
                if o.sfx_delay <= 0.0 {
                    self.sfx_timer = 20;
                    host.sfx(14);
                }
            }
            let o = self.objects[idx].as_mut().unwrap();
            o.spd_y = Self::appr(o.spd_y, -3.5, 0.25);
            if o.y < -16.0 {
                self.objects[idx] = None;
                return;
            }
        } else {
            let o = self.objects[idx].as_mut().unwrap();
            if self.has_dashed {
                o.fly = true;
            }
            o.step += 0.05;
            o.spd_y = host.sin(o.step) * 0.5;
        }
        let (x, y) = {
            let o = self.objects[idx].as_ref().unwrap();
            (o.x, o.y)
        };
        self.pick_fruit(idx, x, y, host);
    }

    /// `lifeup.update` (`Classic.cs:756-763`).
    fn update_lifeup(&mut self, idx: usize) {
        let o = self.objects[idx].as_mut().unwrap();
        o.duration -= 1;
        if o.duration <= 0 {
            self.objects[idx] = None;
        }
    }

    /// `fake_wall.update` (`Classic.cs:774-793`).
    fn update_fake_wall(&mut self, idx: usize, host: &mut dyn Host) {
        self.objects[idx].as_mut().unwrap().hitbox = [-1, -1, 18, 18];
        let pidx = Self::collide(&self.objects, idx, Kind::Player, 0, 0);
        if let Some(pidx) = pidx {
            let d = self.objects[pidx].as_ref().unwrap().dash_effect_time;
            if d > 0 {
                let (x, y) = {
                    let p = self.objects[pidx].as_mut().unwrap();
                    p.spd_x = -(Self::sign(p.spd_x) as f32) * 1.5;
                    p.spd_y = -1.5;
                    p.dash_time = -1;
                    (
                        self.objects[idx].as_ref().unwrap().x,
                        self.objects[idx].as_ref().unwrap().y,
                    )
                };
                self.sfx_timer = 20;
                host.sfx(16);
                self.objects[idx] = None;
                for (dx, dy) in [(0.0, 0.0), (8.0, 0.0), (0.0, 8.0), (8.0, 8.0)] {
                    self.init_object(Obj::new(Kind::Smoke), x + dx, y + dy, None, host);
                }
                self.init_object(Obj::new(Kind::Fruit), x + 4.0, y + 4.0, None, host);
                return;
            }
        }
        self.objects[idx].as_mut().unwrap().hitbox = [0, 0, 16, 16];
    }

    /// `key.update` (`Classic.cs:806-822`).
    fn update_key(&mut self, idx: usize, host: &mut dyn Host) {
        let o = self.objects[idx].as_mut().unwrap();
        let num = o.spr as i32;
        o.spr = 9.0 + (host.sin(self.frames as f32 / 30.0) + 0.5);
        let num2 = o.spr as i32;
        if num2 == 10 && num2 != num {
            o.flip_x = !o.flip_x;
        }
        if Self::check(&self.objects, idx, Kind::Player, 0, 0) {
            host.sfx(23);
            self.sfx_timer = 20;
            self.objects[idx] = None;
            self.has_key = true;
        }
    }

    /// `chest.update` (`Classic.cs:839-853`).
    fn update_chest(&mut self, idx: usize, host: &mut dyn Host) {
        if self.has_key {
            let o = self.objects[idx].as_mut().unwrap();
            o.timer -= 1.0;
            o.x = o.start - 1.0 + host.rnd(3.0);
            if o.timer <= 0.0 {
                self.sfx_timer = 20;
                host.sfx(16);
                let (x, y) = (o.x, o.y);
                self.init_object(Obj::new(Kind::Fruit), x, y - 4.0, None, host);
                self.objects[idx] = None;
            }
        }
    }

    /// `platform.update` (`Classic.cs:871-887`).
    fn update_platform(&mut self, idx: usize) {
        let o = self.objects[idx].as_mut().unwrap();
        let (dir, last) = (o.dir, o.last);
        o.spd_x = dir * 0.65;
        if o.x < -16.0 {
            o.x = 128.0;
        }
        if o.x > 128.0 {
            o.x = -16.0;
        }
        let current_x = o.x;
        let player_on = Self::check(&self.objects, idx, Kind::Player, 0, 0);
        let carry = if player_on {
            None
        } else {
            Self::collide(&self.objects, idx, Kind::Player, 0, -1)
                .map(|pidx| (pidx, (current_x - last) as i32))
        };
        self.objects[idx].as_mut().unwrap().last = current_x;
        if let Some((pidx, delta)) = carry {
            self.move_x(pidx, delta, 1, &NoOpHost);
        }
    }

    /// `Classic.Draw` (`Classic.cs:1720-1838`).
    pub fn draw(&mut self, fb: &mut Framebuffer, art: &PicoAtlas, host: &mut dyn Host) {
        fb.pal();
        if self.start_game {
            let mut num = 10;
            if self.start_game_flash <= 10 {
                num = if self.start_game_flash > 5 {
                    2
                } else if self.start_game_flash > 0 {
                    1
                } else {
                    0
                };
            } else if self.frames % 10 < 5 {
                num = 7;
            }
            if num < 10 {
                for a in [6, 12, 13, 5, 1, 7] {
                    fb.set_pal(a, num);
                }
            }
        }
        let bg = if self.flash_bg {
            self.frames / 5
        } else if self.new_bg {
            2
        } else {
            0
        };
        fb.rectfill(0.0, 0.0, 128.0, 128.0, bg);
        if !self.is_title() {
            for cloud in &mut self.clouds {
                cloud.x += cloud.spd;
                let c = if !self.new_bg { 1 } else { 14 };
                fb.rectfill(
                    cloud.x,
                    cloud.y,
                    cloud.x + cloud.w,
                    cloud.y + 4.0 + (1.0 - cloud.w / 64.0) * 12.0,
                    c,
                );
                if cloud.x > 128.0 {
                    cloud.x = -cloud.w;
                    cloud.y = host.rnd(120.0);
                }
            }
        }
        let mx = self.room_x * 16;
        let my = self.room_y * 16;
        fb.map(art, host.tilemap(), mx, my, 0, 0, 16, 16, 2);
        for i in 0..self.objects.len() {
            let is_early = self.objects[i]
                .as_ref()
                .is_some_and(|o| matches!(o.kind, Kind::Platform | Kind::BigChest));
            if is_early {
                self.draw_object(i, fb, art, host);
            }
        }
        let tx = if self.is_title() { -4 } else { 0 };
        fb.map(art, host.tilemap(), mx, my, tx, 0, 16, 16, 1);
        for i in 0..self.objects.len() {
            let is_early = self.objects[i]
                .as_ref()
                .is_some_and(|o| matches!(o.kind, Kind::Platform | Kind::BigChest));
            if !is_early {
                self.draw_object(i, fb, art, host);
            }
        }
        fb.map(art, host.tilemap(), mx, my, 0, 0, 16, 16, 3);
        for p in &mut self.particles {
            p.x += p.spd;
            p.y += host.sin(p.off);
            p.off += 0.05f32.min(p.spd / 32.0);
            fb.rectfill(p.x, p.y, p.x + p.s as f32, p.y + p.s as f32, p.c);
            if p.x > 132.0 {
                p.x = -4.0;
                p.y = host.rnd(128.0);
            }
        }
        for i in (0..self.dead_particles.len()).rev() {
            let p = &mut self.dead_particles[i];
            p.x += p.spd_x;
            p.y += p.spd_y;
            p.t -= 1;
            if p.t <= 0 {
                self.dead_particles.remove(i);
                continue;
            }
            let d = (p.t / 5) as f32;
            fb.rectfill(p.x - d, p.y - d, p.x + d, p.y + d, 14 + p.t % 2);
        }
        fb.rectfill(-5.0, -5.0, -1.0, 133.0, 0);
        fb.rectfill(-5.0, -5.0, 133.0, -1.0, 0);
        fb.rectfill(-5.0, 128.0, 133.0, 133.0, 0);
        fb.rectfill(128.0, -5.0, 133.0, 133.0, 0);
        if self.is_title() {
            fb.print(art, "press button", 42.0, 96.0, 5);
        }
        if self.level_index() != 30 {
            return;
        }
        if let Some(p) = self
            .objects
            .iter()
            .flatten()
            .find(|o| o.kind == Kind::Player)
        {
            let num4 = 24.0f32.min(40.0 - (p.x + 4.0 - 64.0).abs());
            fb.rectfill(0.0, 0.0, num4, 128.0, 0);
            fb.rectfill(128.0 - num4, 0.0, 128.0, 128.0, 0);
        }
    }

    fn draw_object(
        &mut self,
        idx: usize,
        fb: &mut Framebuffer,
        art: &PicoAtlas,
        host: &mut dyn Host,
    ) {
        let kind = self.objects[idx].as_ref().unwrap().kind;
        match kind {
            Kind::Player => self.draw_player_with_hair(idx, fb, art, host),
            Kind::PlayerSpawn => self.draw_player_spawn(idx, fb, art, host),
            Kind::Balloon => self.draw_balloon(idx, fb, art),
            Kind::FallFloor => self.draw_fall_floor(idx, fb, art),
            Kind::FlyFruit => self.draw_fly_fruit(idx, fb, art, host),
            Kind::Lifeup => self.draw_lifeup(idx, fb, art),
            Kind::FakeWall => self.draw_fake_wall(idx, fb, art),
            Kind::Platform => self.draw_platform(idx, fb, art),
            Kind::Message => self.draw_message(idx, fb, art, host),
            Kind::BigChest => self.draw_big_chest(idx, fb, art, host),
            Kind::Orb => self.draw_orb(idx, fb, art, host),
            Kind::Flag => self.draw_flag(idx, fb, art, host),
            Kind::RoomTitle => self.draw_room_title(idx, fb, art),
            _ => {
                let o = self.objects[idx].as_ref().unwrap();
                if o.spr > 0.0 {
                    fb.spr(art, o.spr, o.x, o.y, 1, 1, o.flip_x, o.flip_y);
                }
            }
        }
    }

    /// `Classic.draw_player` (`Classic.cs:1420-1433`).
    fn draw_player(&mut self, idx: usize, fb: &mut Framebuffer, art: &PicoAtlas, djump: i32) {
        let o = self.objects[idx].as_ref().unwrap();
        let num = match djump {
            2 => {
                if (self.frames / 3 % 2) != 0 {
                    144
                } else {
                    160
                }
            }
            0 => 128,
            _ => 0,
        };
        fb.spr(art, o.spr + num as f32, o.x, o.y, 1, 1, o.flip_x, o.flip_y);
    }

    fn draw_hair(
        &mut self,
        idx: usize,
        facing: i32,
        djump: i32,
        fb: &mut Framebuffer,
        host: &dyn Host,
    ) {
        let num = match djump {
            2 => 7 + (self.frames / 3 % 2) * 4,
            1 => 8,
            _ => 12,
        };
        let o = self.objects[idx].as_ref().unwrap();
        let mut vx = o.x + 4.0 - facing as f32 * 2.0;
        let mut vy = o.y + if host.btn(3) { 4.0 } else { 3.0 };
        if let Some(mut hair) = o.hair {
            for node in &mut hair {
                node.x += (vx - node.x) / 1.5;
                node.y += (vy + 0.5 - node.y) / 1.5;
                fb.circfill(node.x, node.y, node.size, num);
                vx = node.x;
                vy = node.y;
            }
            self.objects[idx].as_mut().unwrap().hair = Some(hair);
        }
    }

    /// `player.draw` (`Classic.cs:299-308`).
    fn draw_player_with_hair(
        &mut self,
        idx: usize,
        fb: &mut Framebuffer,
        art: &PicoAtlas,
        host: &dyn Host,
    ) {
        let o = self.objects[idx].as_mut().unwrap();
        if o.x < -1.0 || o.x > 121.0 {
            o.x = Self::clamp(o.x, -1.0, 121.0);
            o.spd_x = 0.0;
        }
        let (facing, djump) = {
            let o = self.objects[idx].as_ref().unwrap();
            (if o.flip_x { -1 } else { 1 }, o.djump)
        };
        self.draw_hair(idx, facing, djump, fb, host);
        self.draw_player(idx, fb, art, djump);
    }

    fn draw_player_spawn(
        &mut self,
        idx: usize,
        fb: &mut Framebuffer,
        art: &PicoAtlas,
        host: &dyn Host,
    ) {
        let max_djump = self.max_djump;
        self.draw_hair(idx, 1, max_djump, fb, host);
        self.draw_player(idx, fb, art, max_djump);
    }

    fn draw_balloon(&mut self, idx: usize, fb: &mut Framebuffer, art: &PicoAtlas) {
        let o = self.objects[idx].as_ref().unwrap();
        if o.spr == 22.0 {
            let wing = 13.0 + o.offset * 8.0 % 3.0;
            fb.spr(art, wing, o.x, o.y + 6.0, 1, 1, false, false);
            fb.spr(art, o.spr, o.x, o.y, 1, 1, false, false);
        }
    }

    fn draw_fall_floor(&mut self, idx: usize, fb: &mut Framebuffer, art: &PicoAtlas) {
        let o = self.objects[idx].as_ref().unwrap();
        if o.state == 1 {
            fb.spr(
                art,
                23.0 + (15.0 - o.delay) / 5.0,
                o.x,
                o.y,
                1,
                1,
                false,
                false,
            );
        } else if o.state != 2 {
            fb.spr(art, 23.0, o.x, o.y, 1, 1, false, false);
        }
    }

    fn draw_fly_fruit(
        &mut self,
        idx: usize,
        fb: &mut Framebuffer,
        art: &PicoAtlas,
        host: &dyn Host,
    ) {
        let o = self.objects[idx].as_ref().unwrap();
        let mut num = 0.0;
        if !o.fly {
            if host.sin(o.step) < 0.0 {
                num = 1.0 + 0.0f32.max(Self::sign(o.y - o.start) as f32);
            }
        } else {
            num = (num + 0.25) % 3.0;
        }
        let (spr, x, y) = (o.spr, o.x, o.y);
        fb.spr(art, 45.0 + num, x - 6.0, y - 2.0, 1, 1, true, false);
        fb.spr(art, spr, x, y, 1, 1, false, false);
        fb.spr(art, 45.0 + num, x + 6.0, y - 2.0, 1, 1, false, false);
    }

    fn draw_lifeup(&mut self, idx: usize, fb: &mut Framebuffer, art: &PicoAtlas) {
        let o = self.objects[idx].as_mut().unwrap();
        o.flash += 0.5;
        let c = 7.0 + o.flash % 2.0;
        fb.print(art, "1000", o.x - 2.0, o.y, c as i32);
    }

    fn draw_fake_wall(&mut self, idx: usize, fb: &mut Framebuffer, art: &PicoAtlas) {
        let o = self.objects[idx].as_ref().unwrap();
        fb.spr(art, 64.0, o.x, o.y, 1, 1, false, false);
        fb.spr(art, 65.0, o.x + 8.0, o.y, 1, 1, false, false);
        fb.spr(art, 80.0, o.x, o.y + 8.0, 1, 1, false, false);
        fb.spr(art, 81.0, o.x + 8.0, o.y + 8.0, 1, 1, false, false);
    }

    fn draw_platform(&mut self, idx: usize, fb: &mut Framebuffer, art: &PicoAtlas) {
        let o = self.objects[idx].as_ref().unwrap();
        fb.spr(art, 11.0, o.x, o.y - 1.0, 1, 1, false, false);
        fb.spr(art, 12.0, o.x + 8.0, o.y - 1.0, 1, 1, false, false);
    }

    /// `message.draw` (`Classic.cs:902-937`).
    fn draw_message(
        &mut self,
        idx: usize,
        fb: &mut Framebuffer,
        art: &PicoAtlas,
        host: &mut dyn Host,
    ) {
        const TEXT: &str = "-- celeste mountain --#this memorial to those# perished on the climb";
        let near = Self::check(&self.objects, idx, Kind::Player, 4, 0);
        let o = self.objects[idx].as_mut().unwrap();
        if near {
            if o.index < TEXT.len() as f32 {
                o.index += 0.5;
                if o.index >= o.last + 1.0 {
                    o.last += 1.0;
                    host.sfx(35);
                }
            }
            let (mut vx, mut vy) = (8.0, 96.0);
            for i in 0..(o.index as usize).min(TEXT.len()) {
                let ch = TEXT.as_bytes()[i] as char;
                if ch != '#' {
                    fb.rectfill(vx - 2.0, vy - 2.0, vx + 7.0, vy + 6.0, 7);
                    fb.print(art, &ch.to_string(), vx, vy, 0);
                    vx += 5.0;
                } else {
                    vx = 8.0;
                    vy += 7.0;
                }
            }
        } else {
            o.index = 0.0;
            o.last = 0.0;
        }
    }

    /// `big_chest.draw` (`Classic.cs:965-1018`).
    fn draw_big_chest(
        &mut self,
        idx: usize,
        fb: &mut Framebuffer,
        art: &PicoAtlas,
        host: &mut dyn Host,
    ) {
        let state = self.objects[idx].as_ref().unwrap().state;
        if state == 0 {
            let pidx = Self::collide(&self.objects, idx, Kind::Player, 0, 8);
            let grounded = pidx.is_some_and(|p| self.is_solid(p, 0, 1, host));
            if grounded {
                host.music(MusicIndex::None);
                host.sfx(37);
                self.pause_player = true;
                let pidx = pidx.unwrap();
                let p = self.objects[pidx].as_mut().unwrap();
                p.spd_x = 0.0;
                p.spd_y = 0.0;
                let (x, y) = {
                    let o = self.objects[idx].as_mut().unwrap();
                    o.state = 1;
                    o.timer = 60.0;
                    o.particles.clear();
                    (o.x, o.y)
                };
                self.init_object(Obj::new(Kind::Smoke), x, y, None, host);
                self.init_object(Obj::new(Kind::Smoke), x + 8.0, y, None, host);
            }
            let o = self.objects[idx].as_ref().unwrap();
            fb.spr(art, 96.0, o.x, o.y, 1, 1, false, false);
            fb.spr(art, 97.0, o.x + 8.0, o.y, 1, 1, false, false);
        } else if state == 1 {
            let o = self.objects[idx].as_mut().unwrap();
            o.timer -= 1.0;
            self.shake = 5;
            self.flash_bg = true;
            if o.timer <= 45.0 && o.particles.len() < 50 {
                o.particles.push(BigChestParticle {
                    x: 1.0 + host.rnd(14.0),
                    y: 0.0,
                    h: 32.0 + host.rnd(32.0),
                    spd: 8.0 + host.rnd(8.0),
                });
            }
            if o.timer < 0.0 {
                let o = self.objects[idx].as_mut().unwrap();
                o.state = 2;
                o.particles.clear();
                self.flash_bg = false;
                self.new_bg = true;
                self.pause_player = false;
                let (x, y) = (o.x, o.y);
                self.init_object(Obj::new(Kind::Orb), x + 4.0, y + 4.0, None, host);
            }
            let o = self.objects[idx].as_mut().unwrap();
            for p in &mut o.particles {
                p.y += p.spd;
                let top = o.y + 8.0 - p.y;
                let bottom = (top + p.h).min(o.y + 8.0);
                fb.rectfill(o.x + p.x, top, o.x + p.x, bottom, 7);
            }
        }
        let o = self.objects[idx].as_ref().unwrap();
        fb.spr(art, 112.0, o.x, o.y + 8.0, 1, 1, false, false);
        fb.spr(art, 113.0, o.x + 8.0, o.y + 8.0, 1, 1, false, false);
    }

    /// `orb.draw` (`Classic.cs:1030-1050`).
    fn draw_orb(&mut self, idx: usize, fb: &mut Framebuffer, art: &PicoAtlas, host: &mut dyn Host) {
        let cur = Self::appr(self.objects[idx].as_ref().unwrap().spd_y, 0.0, 0.5);
        self.objects[idx].as_mut().unwrap().spd_y = cur;
        let pidx = Self::collide(&self.objects, idx, Kind::Player, 0, 0);
        if cur == 0.0
            && let Some(pidx) = pidx
        {
            self.music_timer = 45;
            host.sfx(51);
            self.freeze = 10;
            self.shake = 10;
            self.objects[idx] = None;
            self.max_djump = 2;
            self.objects[pidx].as_mut().unwrap().djump = 2;
        }
        let o = self.objects[idx].as_ref().unwrap();
        fb.spr(art, 102.0, o.x, o.y, 1, 1, false, false);
        let num = self.frames as f32 / 30.0;
        for i in 0..=7 {
            let a = num + i as f32 / 8.0;
            fb.circfill(
                o.x + 4.0 + host.cos(a) * 8.0,
                o.y + 4.0 + host.sin(a) * 8.0,
                1.0,
                7,
            );
        }
    }

    /// `flag.draw` (`Classic.cs:1068-1086`).
    fn draw_flag(
        &mut self,
        idx: usize,
        fb: &mut Framebuffer,
        art: &PicoAtlas,
        host: &mut dyn Host,
    ) {
        let o = self.objects[idx].as_mut().unwrap();
        o.spr = 118.0 + (self.frames as f32 / 5.0) % 3.0;
        fb.spr(art, o.spr, o.x, o.y, 1, 1, false, false);
        if o.show {
            fb.rectfill(32.0, 2.0, 96.0, 31.0, 0);
            fb.spr(art, 26.0, 55.0, 6.0, 1, 1, false, false);
            let score = o.score;
            fb.print(art, &format!("x{}", score as i32), 64.0, 9.0, 7);
            self.draw_time(49, 16, fb, art);
            fb.print(art, &format!("deaths:{}", self.deaths), 48.0, 24.0, 7);
        } else if Self::check(&self.objects, idx, Kind::Player, 0, 0) {
            host.sfx(55);
            self.sfx_timer = 30;
            self.objects[idx].as_mut().unwrap().show = true;
        }
    }

    /// `room_title.draw` (`Classic.cs:1093-1118`).
    fn draw_room_title(&mut self, idx: usize, fb: &mut Framebuffer, art: &PicoAtlas) {
        let o = self.objects[idx].as_mut().unwrap();
        o.delay -= 1.0;
        if o.delay < -30.0 {
            self.objects[idx] = None;
        } else if o.delay < 0.0 {
            fb.rectfill(24.0, 58.0, 104.0, 70.0, 0);
            if self.room_x == 3 && self.room_y == 1 {
                fb.print(art, "old site", 48.0, 62.0, 7);
            } else if self.level_index() == 30 {
                fb.print(art, "summit", 52.0, 62.0, 7);
            } else {
                let num = (1 + self.level_index()) * 100;
                let x = if num < 1000 { 54 } else { 52 };
                fb.print(art, &format!("{num}m"), x as f32, 62.0, 7);
            }
            self.draw_time(4, 4, fb, art);
        }
    }

    /// `Classic.draw_time` (`Classic.cs:1845-1852`).
    fn draw_time(&self, x: i32, y: i32, fb: &mut Framebuffer, art: &PicoAtlas) {
        let num = self.seconds;
        let num2 = self.minutes % 60;
        let num3 = self.minutes / 60;
        fb.rectfill(x as f32, y as f32, (x + 32) as f32, (y + 6) as f32, 0);
        let text = format!("{:02}:{:02}:{:02}", num3, num2, num);
        fb.print(art, &text, (x + 1) as f32, (y + 1) as f32, 7);
    }
}

/// Host used for `platform.update` carrying a player, where no tile/RNG/input access
/// is needed (`move_x` only calls `is_solid`).
struct NoOpHost;

impl Host for NoOpHost {
    fn rnd(&mut self, _max: f32) -> f32 {
        0.0
    }
    fn btn(&self, _index: i32) -> bool {
        false
    }
    fn dash_dir_x(&self, _facing: i32) -> i32 {
        0
    }
    fn dash_dir_y(&self, _facing: i32) -> i32 {
        0
    }
    fn sin(&self, _a: f32) -> f32 {
        0.0
    }
    fn cos(&self, _a: f32) -> f32 {
        1.0
    }
    fn sfx(&mut self, _num: i32) {}
    fn music(&mut self, _index: MusicIndex) {}
    fn mget(&self, _tx: i32, _ty: i32) -> u8 {
        0
    }
    fn tilemap(&self) -> &[u8] {
        &[]
    }
    fn camera(&mut self, _x: f32, _y: f32) {}
    fn screen_shake(&self) -> crate::settings::ScreenShake {
        crate::settings::ScreenShake::Off
    }
}
