//! Usage examples of the standard library, by qualified name. `avocet doc --stdlib`, the MCP
//! index and the LSP show them next to the declaration.

/// Every public function that programs call and every built-in type has an entry; a test in
/// `stdlib.rs` keeps the two in step.
pub(super) const EXAMPLES: &[(&str, &[&str])] = &[
    ("std.arena.Id", &["let node = pool.get(id)"]),
    (
        "std.arena.Pool",
        &[
            "let mut pool = std.arena.Pool.new<Node>()",
            "let id = pool.insert(node)",
            "let node = pool.get(id) ?? fallback",
            "pool.remove(id)",
        ],
    ),
    ("std.db.Connection", &["defer conn.release()"]),
    ("std.db.Pool", &["let conn = await pool.acquire()?"]),
    (
        "std.db.Transaction",
        &["let id = await tx.insert(\"users\", {\"email\": email, \"age\": age})?"],
    ),
    ("std.db.postgres", &["let pool = db.postgres(dsn, 4)?"]),
    ("std.db.sqlite", &["let pool = db.sqlite(\":memory:\", 1)?"]),
    (
        "std.env.args",
        &["let argv = env.args() // argv[0] is the program"],
    ),
    ("std.env.var", &["let home = env.var(\"HOME\") ?? \".\""]),
    ("std.fs.append_text", &["fs.append_text(log, \"line\\n\")?"]),
    ("std.fs.copy", &["fs.copy(src, dst)?"]),
    (
        "std.fs.create_dir",
        &["fs.create_dir(path.join(root, \"a/b\"))?"],
    ),
    ("std.fs.current_dir", &["let cwd = fs.current_dir()?"]),
    ("std.fs.exists", &["if fs.exists(p) { ... }"]),
    ("std.fs.file_size", &["let bytes = fs.file_size(p)?"]),
    ("std.fs.is_dir", &["fs.is_dir(p)"]),
    ("std.fs.is_file", &["fs.is_file(p)"]),
    ("std.fs.list_dir", &["let names = fs.list_dir(dir)?"]),
    ("std.fs.modified_ms", &["let ms = fs.modified_ms(p)?"]),
    (
        "std.fs.read_bytes",
        &["let bytes = fs.read_bytes(\"image.png\")?"],
    ),
    ("std.fs.read_lines", &["let lines = fs.read_lines(p) ?? []"]),
    (
        "std.fs.read_text",
        &["let raw = fs.read_text(\"config.json\")?"],
    ),
    (
        "std.fs.read_text_async",
        &["let text = await fs.read_text_async(path)?"],
    ),
    ("std.fs.remove_dir", &["fs.remove_dir(empty_dir)?"]),
    ("std.fs.remove_dir_all", &["fs.remove_dir_all(scratch)?"]),
    ("std.fs.remove_file", &["fs.remove_file(p)?"]),
    ("std.fs.rename", &["fs.rename(tmp, final_path)?"]),
    (
        "std.fs.rename_new",
        &["fs.rename_new(tmp, \"out.txt\")? // never replaces \"out.txt\""],
    ),
    (
        "std.fs.temp_dir",
        &["let tmp = path.join(fs.temp_dir(), \"work\")"],
    ),
    (
        "std.fs.write_bytes",
        &["fs.write_bytes(\"image.png\", bytes)?"],
    ),
    (
        "std.fs.write_new",
        &["fs.write_new(\"out.txt\", \"hello\")? // AlreadyExists if present"],
    ),
    (
        "std.fs.write_text",
        &["fs.write_text(\"out.txt\", \"hello\")?"],
    ),
    (
        "std.fs.write_text_async",
        &["let _ = await fs.write_text_async(path, text)?"],
    ),
    (
        "std.http.accept",
        &["let request = await http.accept(server)?"],
    ),
    ("std.http.address", &["let address = http.address(server)?"]),
    ("std.http.body", &["let body = http.body(request)?"]),
    (
        "std.http.body_bytes",
        &["let bytes = http.body_bytes(request)"],
    ),
    (
        "std.http.get_json",
        &["let user = await std.http.get_json<User>(\"https://example.com/users/1\")?"],
    ),
    (
        "std.http.get_text",
        &["let body = await std.http.get_text(\"https://example.com\")?"],
    ),
    (
        "std.http.headers",
        &["let headers = http.headers(request)?"],
    ),
    (
        "std.http.listen",
        &["let server = http.listen(\"127.0.0.1:0\")?"],
    ),
    (
        "std.http.listen_tls",
        &["let server = http.listen_tls(address, cert, key)?"],
    ),
    ("std.http.method", &["let method = http.method(request)"]),
    (
        "std.http.protocol",
        &["let protocol = http.protocol(request)"],
    ),
    (
        "std.http.request",
        &["let response = await http.request(\"POST\", url, body)?"],
    ),
    (
        "std.http.request_bytes",
        &["let response = await http.request_bytes(\"POST\", url, headers, bytes)?"],
    ),
    (
        "std.http.request_bytes_with_options",
        &[
            "let response = await http.request_bytes_with_options(\"POST\", url, headers, bytes, \"\", true)?",
        ],
    ),
    (
        "std.http.request_with_options",
        &["let response = await http.request_with_options(\"GET\", url, \"\", ca, false)?"],
    ),
    (
        "std.http.respond",
        &["let _ = http.respond(request, 200, body)?"],
    ),
    (
        "std.http.respond_bytes",
        &["http.respond_bytes(request, 200, headers, bytes)?"],
    ),
    (
        "std.http.respond_with_content_type",
        &[
            "let _ = http.respond_with_content_type(request, 200, \"text/html; charset=utf-8\", body)?",
        ],
    ),
    ("std.http.target", &["let target = http.target(request)"]),
    ("std.io.eprint", &["io.eprint(\"progress: \")"]),
    ("std.io.eprintln", &["io.eprintln(\"error: {msg}\")"]),
    ("std.io.print", &["io.print(\"{done}/{total} \")"]),
    ("std.io.println", &["io.println(\"ready\")"]),
    ("std.io.read_line", &["let line = std.io.read_line()"]),
    (
        "std.json.decode",
        &["let cfg = std.json.decode<AppConfig>(raw)?"],
    ),
    ("std.json.encode", &["let json_str = std.json.encode(user)"]),
    ("std.math.sqrt", &["let root = std.math.sqrt(2.0)"]),
    (
        "std.mime.from_extension",
        &["let mime = std.mime.from_extension(\"png\")"],
    ),
    (
        "std.net.accept",
        &["let socket = await net.accept(listener)?"],
    ),
    ("std.net.address", &["let address = net.address(listener)?"]),
    (
        "std.net.connect",
        &["let socket = await net.connect(address)?"],
    ),
    (
        "std.net.connect_tls",
        &["let socket = await net.connect_tls(address, host, ca)?"],
    ),
    (
        "std.net.listen",
        &["let listener = net.listen(\"127.0.0.1:0\")?"],
    ),
    (
        "std.net.listen_tls",
        &["let listener = net.listen_tls(address, cert, key)?"],
    ),
    (
        "std.net.read",
        &["let bytes = await net.read(socket, 1024)?"],
    ),
    (
        "std.net.write",
        &["let _ = await net.write(socket, bytes)?"],
    ),
    (
        "std.par.dot_f32",
        &["let d = std.par.dot_f32(a, b)"],
    ),
    (
        "std.par.dot_f64",
        &["let d = std.par.dot_f64(a, b)"],
    ),
    (
        "std.par.map",
        &["let scaled = std.par.map(data, |x| x * 2.0)"],
    ),
    (
        "std.par.reduce",
        &["let sum = std.par.reduce(xs, 0.0, |acc, x| acc + x)"],
    ),
    (
        "std.par.scale_add",
        &["let out = std.par.scale_add(a, b, f32(2.0))"],
    ),
    (
        "std.par.scale_add_f64",
        &["let out = std.par.scale_add_f64(a, b, 2.0)"],
    ),
    (
        "std.par.sum_f32",
        &["let total = std.par.sum_f32(xs)"],
    ),
    (
        "std.par.sum_f64",
        &["let total = std.par.sum_f64(xs)"],
    ),
    (
        "std.par.sum_i64",
        &["let total = std.par.sum_i64(xs)"],
    ),
    (
        "std.par.zip_map",
        &["let out = std.par.zip_map(a, b, |x, y| alpha * x + y)"],
    ),
    ("std.path.components", &["path.components(\"/usr/bin\")"]),
    (
        "std.path.extension",
        &["path.extension(\"a/b.tar.gz\") == Some(\"gz\")"],
    ),
    (
        "std.path.file_name",
        &["path.file_name(\"a/b.txt\") == Some(\"b.txt\")"],
    ),
    ("std.path.is_absolute", &["path.is_absolute(\"/tmp\")"]),
    ("std.path.join", &["let p = path.join(dir, \"notes.txt\")"]),
    (
        "std.path.normalize",
        &["path.normalize(\"a/./b/../c\") == \"a/c\""],
    ),
    ("std.path.parent", &["let dir = path.parent(p) ?? \".\""]),
    ("std.path.separator", &["path.separator()"]),
    (
        "std.path.stem",
        &["path.stem(\"a/b.tar.gz\") == Some(\"b.tar\")"],
    ),
    ("std.path.to_native", &["let shown = path.to_native(p)"]),
    (
        "std.path.with_extension",
        &["path.with_extension(\"r.txt\", \"md\")"],
    ),
    ("std.process.exit", &["process.exit(2)"]),
    (
        "std.process.run",
        &["let output = await std.process.run(\"tool\", [\"--version\"], none, 5000, 4096)?"],
    ),
    (
        "task.scope",
        &["await task.scope(|s| async { let t = s.spawn(|| work())\n return await t })"],
    ),
    ("std.tensor.Tensor", &["let out = matrix.matmul(vector)?"]),
    (
        "std.tensor.from_dlpack",
        &["let t = tensor.from_dlpack<f32>(py_tensor)?"],
    ),
    (
        "std.tensor.from_list",
        &["let m = tensor.from_list<f32>(values, [rows, cols])?"],
    ),
    (
        "std.time.Duration",
        &["let budget = time.sec(1) + time.ms(500)"],
    ),
    ("std.time.Instant", &["let took = start.elapsed()"]),
    ("std.time.ms", &["let d = time.ms(250)"]),
    ("std.time.now", &["let start = time.now()"]),
    ("std.time.ns", &["let d = time.ns(800)"]),
    ("std.time.sec", &["let d = time.sec(3)"]),
    ("std.time.secs_f64", &["let d = time.secs_f64(0.25)"]),
    ("std.time.sleep", &["time.sleep(time.ms(20))"]),
    ("std.time.unix_ms", &["let stamp = time.unix_ms()"]),
    ("std.time.us", &["let d = time.us(12)"]),
    (
        "std.url.parse",
        &["let parsed = url.parse(\"https://example.com/image.png\")?"],
    ),
];
