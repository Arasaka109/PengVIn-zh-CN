use std::cmp::{Ordering, Reverse};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::{Acquire, Relaxed, Release}};
use std::sync::{Arc, LazyLock, OnceLock};
use std::time::Instant;

use pengvin_probe::{Mutex, MutexGuard};
use pengvin_shader::lane::merge::{self, Gathered, MOST_VARIANTS};
use pengvin_shader::lane::{Lists, lists};

use super::{
    Binding, CompactCompute, MadeStage, Program, Recipe, StageInput, StageIo, VK_SHADER_STAGE_COMPUTE_BIT, backend,
    compute_options, objects, store_objects,
};
use crate::d3d12x::compiler;
use crate::d3d12x::object_store::family::Family as Kept;
use crate::vk::VkBufferAlloc;
use crate::vk::ffi::{VK_BUFFER_USAGE_STORAGE_BUFFER_BIT, VkShaderEXT};

type Key = [u8; 32];

const QUIET: u64 = 240;
const SPARE: u64 = 3 << 30;

pub(in crate::d3d12x) struct Family {
    pub shader: VkShaderEXT,
    pub constants: u64,
    pub whole: bool,
    full: bool,
    members: Vec<Key>,
    sketch: Vec<u32>,
    _object: Arc<objects::StageObject>,
    _constants: VkBufferAlloc,
}

#[derive(Clone)]
pub(in crate::d3d12x) struct Hit {
    pub family: Arc<Family>,
    pub variant: u32,
    pub lists: Lists,
}

struct Member {
    key: Key,
    id: u32,
    lists: Lists,
    program: Arc<CompactCompute>,
    sketch: OnceLock<Vec<u32>>,
    passed: AtomicBool,
    seat: Mutex<Option<(Arc<Family>, u32)>>,
}

#[derive(Default)]
pub(super) struct Cell {
    asked: AtomicBool,
    member: OnceLock<Option<Arc<Member>>>,
}

struct Cluster {
    members: Vec<Arc<Member>>,
    old: usize,
    sketch: Vec<u32>,
}

struct Book {
    members: HashMap<Key, Arc<Member>>,
    families: HashMap<Key, Arc<OnceLock<Option<Arc<Family>>>>>,
    waiting: Vec<Arc<Member>>,
    most: usize,
}

static BOOK: LazyLock<Mutex<Book>> = LazyLock::new(|| {
    Mutex::new(Book { members: HashMap::new(), families: HashMap::new(), waiting: Vec::new(), most: MOST_VARIANTS })
});
static WAITING: AtomicUsize = AtomicUsize::new(0);
static LAST: AtomicU64 = AtomicU64::new(0);
static BUSY: AtomicBool = AtomicBool::new(false);

fn book() -> MutexGuard<'static, Book> {
    BOOK.lock().unwrap_or_else(|e| e.into_inner())
}

fn told(program: &CompactCompute) -> Recipe<'_> {
    Recipe::resolve(program.patched(), program.stage, compute_options(program, false))
}

fn input(vk: &backend::VkBackend, translation: Key) -> StageInput {
    StageInput {
        translation,
        stage: VK_SHADER_STAGE_COMPUTE_BIT,
        link: objects::Link::default(),
        subgroups: vk.shader_object_subgroups(VK_SHADER_STAGE_COMPUTE_BIT, false),
    }
}

fn shared(a: &[u32], b: &[u32]) -> usize {
    let (mut i, mut j, mut count) = (0, 0, 0);
    while i < a.len() && j < b.len() {
        match a[i].cmp(&b[j]) {
            Ordering::Less => i += 1,
            Ordering::Greater => j += 1,
            Ordering::Equal => (i, j, count) = (i + 1, j + 1, count + 1),
        }
    }
    count
}

fn united(a: &[u32], b: &[u32]) -> Vec<u32> {
    let mut all = Vec::with_capacity(a.len().max(b.len()));
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        all.push(a[i].min(b[j]));
        let order = a[i].cmp(&b[j]);
        i += usize::from(order != Ordering::Greater);
        j += usize::from(order != Ordering::Less);
    }
    all.extend_from_slice(&a[i..]);
    all.extend_from_slice(&b[j..]);
    all
}

impl Member {
    fn sketch(&self) -> &[u32] {
        self.sketch.get().map_or(&[], Vec::as_slice)
    }

    fn seat(&self) -> MutexGuard<'_, Option<(Arc<Family>, u32)>> {
        self.seat.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn sit(&self, family: &Arc<Family>, variant: u32) {
        let mut seat = self.seat();
        if seat.as_ref().is_none_or(|(held, _)| held.members.len() < family.members.len()) {
            *seat = Some((Arc::clone(family), variant));
        }
    }
}

impl Binding {
    pub(in crate::d3d12x) fn hit(&self, program: &Arc<CompactCompute>) -> Option<Hit> {
        let shape = !program.wave64 && matches!(&program.io, StageIo::Cs(io) if io.threads == [32, 1, 1]);
        if !shape {
            return None;
        }
        let cell = &self.hits;
        if !cell.asked.load(Relaxed) && !cell.asked.swap(true, Relaxed) {
            let (cell, program) = (Arc::clone(cell), Arc::clone(program));
            compiler::specialize_soon(move || {
                let _ = cell.member.set(find(&program));
            });
        }
        let member = cell.member.get()?.as_ref()?;
        let (family, variant) = member.seat().clone()?;
        Some(Hit { family, variant, lists: member.lists })
    }
}

fn find(program: &Arc<CompactCompute>) -> Option<Arc<Member>> {
    let vk = backend::get()?;
    let recipe = told(program);
    if !matches!(recipe.program, Program::Title) {
        return None;
    }
    let lists = lists(recipe.source(), &recipe.options)?;
    let member = {
        let mut book = book();
        let key = recipe.translation();
        if let Some(known) = book.members.get(&key) {
            return Some(Arc::clone(known));
        }
        let member = Arc::new(Member {
            key,
            id: recipe.id,
            lists,
            program: Arc::clone(program),
            sketch: OnceLock::new(),
            passed: AtomicBool::new(false),
            seat: Mutex::new(None),
        });
        book.members.insert(key, Arc::clone(&member));
        member
    };
    if !restored(vk, &member) {
        match merge::sketch(&merge::Member { code: recipe.source(), options: &recipe.options }) {
            Ok(sketch) => {
                let _ = member.sketch.set(sketch);
                let mut book = book();
                book.waiting.push(Arc::clone(&member));
                WAITING.store(book.waiting.len(), Relaxed);
                LAST.store(crate::frame::current(), Relaxed);
            }
            Err(why) => tracing::debug!(program = format_args!("{:08x}", recipe.id), why = %why.0, "shades its ray hits alone"),
        }
    }
    Some(member)
}

fn restored(vk: &'static backend::VkBackend, member: &Arc<Member>) -> bool {
    let near = {
        let book = book();
        let made = book.families.values().filter_map(|cell| cell.get()?.as_ref());
        made.filter(|family| family.members.contains(&member.key)).max_by_key(|family| family.members.len()).cloned()
    };
    let family = near.or_else(|| {
        let key = vk.object_store.family_of(&member.key)?;
        let cell = Arc::clone(book().families.entry(key).or_default());
        cell.get_or_init(|| restore(vk, key)).clone()
    });
    if let Some(family) = &family {
        seat(family);
    }
    member.seat().is_some()
}

fn restore(vk: &'static backend::VkBackend, key: Key) -> Option<Arc<Family>> {
    let kept = vk.object_store.family(&key)?;
    let input = input(vk, key);
    let (object, _) = objects::stored_stage(vk, &input, || vk.stored_object(&input.key()))?;
    objects::warm::asked(&input, &object);
    place(vk, object, kept)
}

fn place(vk: &'static backend::VkBackend, object: Arc<objects::StageObject>, kept: Kept) -> Option<Arc<Family>> {
    let Kept { members, table, sketch, whole, full, .. } = kept;
    let bytes = size_of_val(&table[..]);
    let constants = vk.ctx.create_fed_buffer(bytes as u64, VK_BUFFER_USAGE_STORAGE_BUFFER_BIT, true).ok()?;
    if constants.mapped.is_null() || constants.device_address == 0 || !constants.device_address.is_multiple_of(16) {
        return None;
    }
    unsafe { std::ptr::copy_nonoverlapping(table.as_ptr().cast::<u8>(), constants.mapped, bytes) };
    Some(Arc::new(Family {
        shader: object.shader(),
        constants: constants.device_address,
        whole,
        full,
        members,
        sketch,
        _object: object,
        _constants: constants,
    }))
}

fn seat(family: &Arc<Family>) {
    let members: Vec<_> = {
        let book = book();
        family.members.iter().enumerate().filter_map(|(k, key)| Some((k as u32, Arc::clone(book.members.get(key)?)))).collect()
    };
    members.iter().for_each(|(variant, member)| member.sit(family, *variant));
    book().families.retain(|_, cell| cell.get().is_none_or(|made| made.as_ref().is_none_or(|made| Arc::strong_count(made) > 1)));
}

pub(in crate::d3d12x) fn tick() {
    let now = crate::frame::current();
    if WAITING.load(Relaxed) == 0 || now.saturating_sub(LAST.load(Relaxed)) < QUIET || BUSY.load(Relaxed) {
        return;
    }
    if (pengvin_linux::mem::available() as u64) < SPARE {
        LAST.store(now, Relaxed);
        return;
    }
    if BUSY.swap(true, Acquire) {
        return;
    }
    compiler::specialize_soon(|| {
        struct Done;
        impl Drop for Done {
            fn drop(&mut self) {
                BUSY.store(false, Release);
            }
        }
        let _done = Done;
        group();
    });
}

fn grown(book: &Book, lead: &Member) -> Option<(Vec<Arc<Member>>, Vec<u32>)> {
    if lead.passed.swap(true, Relaxed) {
        return None;
    }
    let near = |family: &&Arc<Family>| 2 * shared(&family.sketch, lead.sketch()) >= lead.sketch().len();
    let made = book.families.values().filter_map(|cell| cell.get()?.as_ref());
    let family = made.filter(|family| !family.full && family.members.len() < book.most).filter(near).max_by_key(|family| shared(&family.sketch, lead.sketch()))?;
    let members = family.members.iter().map(|key| book.members.get(key).cloned()).collect::<Option<Vec<_>>>()?;
    Some((members, family.sketch.clone()))
}

fn picked() -> Option<Cluster> {
    let book = book();
    let mut left = book.waiting.clone();
    left.sort_by_key(|member| (Reverse(member.sketch().len()), member.key));
    let lead = Arc::clone(left.first()?);
    let (mut members, sketch) = grown(&book, &lead).unwrap_or_default();
    let old = members.len();
    let most = book.most;
    drop(book);
    left.remove(0);
    let mut all = united(&sketch, lead.sketch());
    members.push(lead);
    while members.len() < most {
        let known = |member: &Arc<Member>| (shared(&all, member.sketch()), member.sketch().len());
        let next = left
            .iter()
            .enumerate()
            .map(|(k, member)| (k, known(member)))
            .filter(|&(_, (held, size))| 2 * held >= size)
            .min_by_key(|&(_, (held, size))| (size - held) * 1024 / size.max(1));
        let Some((k, _)) = next else { break };
        let member = left.remove(k);
        all = united(&all, member.sketch());
        members.push(member);
    }
    Some(Cluster { members, old, sketch })
}

fn group() {
    let (Some(vk), Some(cluster)) = (backend::get(), picked()) else { return };
    let started = Instant::now();
    let made = gather(vk, &cluster);
    let Cluster { members, old, .. } = cluster;
    let ids = || members.iter().map(|member| format!("{:08x}", member.id)).collect::<Vec<_>>().join("+");
    let mut book = book();
    match made {
        Ok(Some((key, family))) => {
            book.waiting.retain(|member| !family.members.contains(&member.key));
            let cell = OnceLock::from(Some(Arc::clone(&family)));
            book.families.insert(key, Arc::new(cell));
            WAITING.store(book.waiting.len(), Relaxed);
            drop(book);
            seat(&family);
            tracing::info!(programs = family.members.len(), of = members.len(), took = ?started.elapsed(), "ray hits of many materials share a shader");
        }
        Ok(None) => members[old..].iter().for_each(|member| member.passed.store(true, Relaxed)),
        Err(why) if members.len() > 1 => {
            tracing::warn!(programs = ids(), %why, "a family of ray hits was too much for one shader");
            members[old..].iter().for_each(|member| member.passed.store(true, Relaxed));
            if old == 0 {
                book.most = (members.len() / 2).max(1);
            }
        }
        Err(why) => {
            tracing::warn!(programs = ids(), %why, "shades its ray hits alone");
            book.waiting.retain(|member| member.key != members[0].key);
            WAITING.store(book.waiting.len(), Relaxed);
        }
    }
}

fn gather(vk: &'static backend::VkBackend, cluster: &Cluster) -> Result<Option<(Key, Arc<Family>)>, String> {
    let started = Instant::now();
    let Cluster { members, old, sketch } = cluster;
    let old = *old;
    let recipes: Vec<Recipe<'_>> = members.iter().map(|member| told(&member.program)).collect();
    let parts: Vec<_> = recipes.iter().map(|recipe| merge::Member { code: recipe.source(), options: &recipe.options }).collect();
    let (made, trace) = merge::gather(&parts, old).map_err(|why| why.0)?;
    let Gathered { mut shader, whole, full, taken, width, table } = made;
    if old != 0 && (taken.len() <= old || (0..old).any(|k| !taken.contains(&k))) {
        return Ok(None);
    }
    let mut bound = 0;
    backend::bind_literals(&mut shader.words, &shader.literal_samplers, |_, _| bound += 1);
    if bound != shader.literal_samplers.len() {
        return Err("one of its samplers has no number".to_owned());
    }
    let sketch = taken.iter().filter(|&&k| k >= old).fold(sketch.clone(), |all, &k| united(&all, members[k].sketch()));
    let taken: Vec<&Arc<Member>> = taken.iter().map(|&k| &members[k]).collect();
    let mut hash = blake3::Hasher::new();
    hash.update(b"ray-hits-v2");
    taken.iter().for_each(|member| {
        hash.update(&member.key);
    });
    let key = *hash.finalize().as_bytes();
    let input = input(vk, key);
    let spirv = objects::Spirv::recorded(shader.words, &trace, &[]);
    let (object, how) =
        objects::stage(vk, &input, &|key| vk.stored_object(key), &|key| vk.stored_object_by_spirv(key), &|| Arc::clone(&spirv))?;
    let stage = MadeStage { object: Arc::clone(&object), made: how, took: started.elapsed(), program: taken[0].id };
    let kept = Kept {
        members: taken.iter().map(|member| member.key).collect(),
        width,
        table,
        sketch,
        whole,
        full,
    };
    let saved = store_objects(vk, &[stage])
        .and_then(|()| vk.object_store.save_family(&key, &kept, spirv.proofs.first()).map_err(|why| why.to_string()));
    if let Err(why) = saved.or_else(|why| if vk.keeps_objects() { Err(why) } else { Ok(()) }) {
        tracing::warn!(%why, "a family of ray hits was not saved");
    }
    let family = place(vk, object, kept).ok_or("no memory for its constants")?;
    Ok(Some((key, family)))
}
