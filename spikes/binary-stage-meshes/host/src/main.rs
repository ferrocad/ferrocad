//! Drive the JSON and binary `stage_meshes` hooks through wasmi and compare
//! fuel, bytes and decoded rows.
//!
//! This is the (b) spike: it proves the binary body round-trips through the
//! same core-wasm ABI the real addon uses, and gives a real wasmi fuel number
//! rather than a size estimate.

use anyhow::{anyhow, bail, Context, Result};
use wasmi::{Config, Engine, Linker, Memory, Module, Store, TypedFunc};

use mesh_codec::Row;

const BUDGET: u64 = 500_000_000;
const HAVE: &str = "[]";

type Hook = TypedFunc<(i32, i32), i64>;

fn unpack(packed: i64) -> (i32, usize) {
    let ptr = (packed as u64 & 0xffff_ffff) as u32 as i32;
    let len = ((packed as u64 >> 32) & 0xffff_ffff) as usize;
    (ptr, len)
}

fn call_hook(
    store: &mut Store<()>,
    memory: Memory,
    alloc: TypedFunc<i32, i32>,
    dealloc: TypedFunc<(i32, i32), ()>,
    hook: Hook,
    have: &str,
) -> Result<Vec<u8>> {
    let request = have.as_bytes();
    let ptr = alloc
        .call(&mut *store, request.len() as i32)
        .map_err(|error| anyhow!("alloc: {error}"))?;
    if ptr == 0 && !request.is_empty() {
        bail!("alloc returned null");
    }
    if !request.is_empty() {
        let start = ptr as usize;
        let end = start
            .checked_add(request.len())
            .ok_or_else(|| anyhow!("request overflows the address space"))?;
        memory
            .data_mut(&mut *store)
            .get_mut(start..end)
            .ok_or_else(|| anyhow!("request outside memory"))?
            .copy_from_slice(request);
    }

    let packed = hook
        .call(&mut *store, (ptr, request.len() as i32))
        .map_err(|error| anyhow!("hook: {error}"))?;
    let (response_ptr, response_len) = unpack(packed);
    let response = memory
        .data(&*store)
        .get(response_ptr as usize..response_ptr as usize + response_len)
        .ok_or_else(|| anyhow!("response outside memory"))?
        .to_vec();

    let _ = dealloc.call(&mut *store, (ptr, request.len() as i32));
    let _ = dealloc.call(&mut *store, (response_ptr, response_len as i32));
    Ok(response)
}

fn measure(
    store: &mut Store<()>,
    memory: Memory,
    alloc: TypedFunc<i32, i32>,
    dealloc: TypedFunc<(i32, i32), ()>,
    hook: Hook,
    have: &str,
) -> Result<(usize, u64)> {
    store
        .set_fuel(BUDGET)
        .map_err(|error| anyhow!("set fuel: {error}"))?;
    let bytes = call_hook(store, memory, alloc, dealloc, hook, have)?;
    let remaining = store
        .get_fuel()
        .map_err(|error| anyhow!("fuel: {error}"))?;
    Ok((bytes.len(), BUDGET - remaining))
}

fn main() -> Result<()> {
    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "target/wasm32-unknown-unknown/release/ferrocad_binary_mesh_guest.wasm".to_string());
    let bytes = std::fs::read(&path).with_context(|| format!("read {path}"))?;

    let mut config = Config::default();
    config.consume_fuel(true);
    let engine = Engine::new(&config);
    let module = Module::new(&engine, &bytes).map_err(|error| anyhow!("module: {error}"))?;

    let mut store = Store::new(&engine, ());
    store
        .set_fuel(BUDGET)
        .map_err(|error| anyhow!("set fuel: {error}"))?;
    let linker = Linker::new(&engine);
    let instance = linker
        .instantiate_and_start(&mut store, &module)
        .map_err(|error| anyhow!("instantiate: {error}"))?;

    let memory = instance
        .get_memory(&store, "memory")
        .ok_or_else(|| anyhow!("no memory"))?;
    let alloc = instance
        .get_typed_func::<i32, i32>(&store, "ferrocad_alloc")
        .map_err(|error| anyhow!("alloc: {error}"))?;
    let dealloc = instance
        .get_typed_func::<(i32, i32), ()>(&store, "ferrocad_dealloc")
        .map_err(|error| anyhow!("dealloc: {error}"))?;
    let json = instance
        .get_typed_func::<(i32, i32), i64>(&store, "ferrocad_stage_meshes_json")
        .map_err(|error| anyhow!("json hook: {error}"))?;
    let binary = instance
        .get_typed_func::<(i32, i32), i64>(&store, "ferrocad_stage_meshes_bin")
        .map_err(|error| anyhow!("bin hook: {error}"))?;

    let (json_bytes, json_first) = measure(&mut store, memory, alloc, dealloc, json, HAVE)?;
    let (json_bytes_again, json_second) =
        measure(&mut store, memory, alloc, dealloc, json, HAVE)?;
    let (bin_bytes, bin_first) = measure(&mut store, memory, alloc, dealloc, binary, HAVE)?;
    let (bin_bytes_again, bin_second) =
        measure(&mut store, memory, alloc, dealloc, binary, HAVE)?;

    let json_body = call_hook(&mut store, memory, alloc, dealloc, json, HAVE)?;
    let bin_body = call_hook(&mut store, memory, alloc, dealloc, binary, HAVE)?;
    let json_rows: Vec<Row> =
        serde_json::from_slice(&json_body).context("decode the JSON body")?;
    let bin_rows = mesh_codec::decode(&bin_body).map_err(|error| anyhow!("decode bin: {error}"))?;
    if json_rows != bin_rows {
        bail!("the JSON and binary bodies decode to different rows");
    }

    println!("hook            body bytes   fuel first   fuel second");
    println!("json            {json_bytes:>10}   {json_first:>10}   {json_second:>11}");
    println!("binary          {bin_bytes:>10}   {bin_first:>10}   {bin_second:>11}");
    println!(
        "first-call fuel ratio (json/binary): {:.2}x",
        json_first as f64 / bin_first.max(1) as f64
    );
    println!(
        "body-size ratio (json/binary):       {:.2}x",
        json_bytes as f64 / bin_bytes.max(1) as f64
    );
    println!(
        "cache-hit body sizes agree: {} / {}",
        json_bytes == json_bytes_again,
        bin_bytes == bin_bytes_again
    );
    println!(
        "rows: {} ({} positions, {} triangles)",
        json_rows.len(),
        json_rows[0].positions.len(),
        json_rows[0].triangles.len() / 3
    );

    Ok(())
}
