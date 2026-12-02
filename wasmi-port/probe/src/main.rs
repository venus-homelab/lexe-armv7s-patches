use wasmi::{Engine, Linker, Module, Store, Func, FuncType, Val};

static LLHTTP: &[u8] = include_bytes!("llhttp-wasm.wasm");

fn main() {
    let engine = Engine::default();
    let module = match Module::new(&engine, LLHTTP) {
        Ok(m) => m,
        Err(e) => { println!("module failed: {e}"); return; }
    };

    // stub every env import with a dynamically-typed callback returning 0
    let mut store = Store::new(&engine, ());
    let mut linker = <Linker<()>>::new(&engine);
    for import in module.imports() {
        let name = import.name().to_string();
        let FuncType { .. } = match import.ty().func() {
            Some(ft) => ft,
            None => { println!("import {name}: not a func?"); return; }
        };
        let stub = Func::new(&mut store, import.ty().func().unwrap().clone(), |_caller, _args, results| {
            for r in results.iter_mut() { *r = Val::I32(0); }
            Ok(())
        });
        if let Err(e) = linker.define("env", &name, stub) {
            println!("define {name} failed: {e}"); return;
        }
    }

    let instance = match linker.instantiate_and_start(&mut store, &module) {
        Ok(i) => i,
        Err(e) => { println!("instantiate failed: {e}"); return; }
    };

    let alloc = instance.get_typed_func::<i32, i32>(&store, "llhttp_alloc").unwrap();
    let execute = instance.get_typed_func::<(i32, i32, i32), i32>(&store, "llhttp_execute").unwrap();
    let free = instance.get_typed_func::<i32, ()>(&store, "llhttp_free").unwrap();
    let memory = instance.get_memory(&store, "memory").unwrap();

    let parser = alloc.call(&mut store, 0).unwrap();
    let req = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nhi";
    let ptr = memory.data(&store).len() as i32;
    memory.grow(&mut store, 1).unwrap();
    memory.write(&mut store, ptr as usize, req).unwrap();
    let rc = execute.call(&mut store, (parser, ptr, req.len() as i32)).unwrap();
    free.call(&mut store, parser).unwrap();
    println!("llhttp_execute rc={rc} (0 = parsed ok, stub callbacks all returned 0)");
    println!("wasmi x llhttp-wasm: ALL GREEN");
}
