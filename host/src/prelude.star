# The BUILD surface. All callbacks run in the current package's evaluator.
def ignore(*args, **kwargs):
    pass

package = ignore
visibility = ignore
exports_files = ignore
licenses = ignore
distribs = ignore
DefaultInfo = ignore

def depset(direct):
    return direct

def builtin(kind):
    def register(*args, **kwargs):
        forge_record(kind, kwargs, {}, None)
    return register

def attribute(kind):
    def make(default = None, **kwargs):
        return (kind, default)
    return make

attr = struct(**{k: attribute(k) for k in ["label", "label_list", "output", "output_list", "string", "bool", "int", "string_list"]})

def rule(implementation, attrs = {}, **kwargs):
    origin, func, kind = forge_definition(implementation)
    schema = {k: a[0] for k, a in attrs.items()}
    defaults = {k: a[1] for k, a in attrs.items() if a[1] != None}
    def register(**kw):
        values = dict(defaults)
        values.update(kw)
        if kwargs.get("toolchains"):
            values["toolchains"] = kwargs["toolchains"]
        forge_record(kind, values, schema, (origin, func))
    return register

def select(options, **kwargs):
    for k in options:
        if k in ["@rules_rs//rs/platforms/config:x86_64-unknown-linux-gnu", "@rules_rust//rust/platform:x86_64-unknown-linux-gnu", "//:linux_x86_64", "@io_bazel_rules_go//go/platform:linux", "@io_bazel_rules_go//go/platform:linux_amd64", "@io_bazel_rules_go//go/platform:amd64", "//src/conditions:linux", "//src/conditions:linux_x86_64", "@platforms//os:linux", "@platforms//cpu:x86_64", "@rules_go//go/platform:linux", "@rules_go//go/platform:linux_amd64", "@rules_go//go/platform:amd64"]:
            return options[k]
    if "//conditions:default" in options:
        return options["//conditions:default"]
    fail("no Linux selection in " + str(options.keys()))

def glob(include, exclude = [], **kwargs):
    return forge_glob(include, exclude)

def Label(x):
    if x.startswith("@") and "//" not in x:
        return struct(workspace_name = x[1:], workspace_root = "external/" + x[1:])
    return forge_label(x)

def file(p, owner):
    return struct(path = p, short_path = p.removeprefix("bazel-out/forge/bin/"), basename = p.split("/")[-1], owner = struct(package = owner))

def path(x):
    return x if type(x) == "string" else x.path

def make_args():
    items = []
    def add_all(seq, map_each = None):
        items.extend([map_each(x) if map_each else x for x in seq])
    return struct(items = items, add = items.append, add_all = add_all)

def toolchain_info(impl, attrs, paths):
    files = struct(**{k: file(v, "") for k, v in paths.items()})
    result = impl(struct(attr = struct(**attrs), file = files, executable = files))
    return result[0] if type(result) == "list" else result

def _provider_field(v):
    if type(v) == "dict":
        return struct(**v)
    return v

def _provider(values):
    return struct(**{k: _provider_field(v) for k, v in values.items()})

def record_commands(impl, schema, values, inputs, out, pkg, owners, bindings):
    files = {}
    single = {}
    attrs = {}
    for k, kind in schema.items():
        if kind in ["label", "label_list"]:
            files[k] = [file(p, owners[p]) for p in inputs.get(k, [])]
            if kind == "label" and files[k]:
                single[k] = files[k][0]
        else:
            attrs[k] = values.get(k)
    commands = []
    def run(executable, arguments = [], outputs = [], mnemonic = "Run", **kwargs):
        argv = [path(executable)]
        for arg in arguments:
            if hasattr(arg, "items"):
                argv.extend([path(x) for x in arg.items])
            else:
                argv.append(path(arg))
        commands.append(dict(mnemonic = mnemonic, argv = argv, outputs = [path(p) for p in outputs]))
    def run_shell(command, outputs, env = {}, mnemonic = "RunShell", **kwargs):
        commands.append(dict(mnemonic = mnemonic, shell = command, env = env, outputs = [path(p) for p in outputs]))
    def write(output, content):
        commands.append(dict(mnemonic = "Write", text = content, outputs = [path(output)]))
    def declare_file(name):
        return file(out.rsplit("/", 1)[0] + "/" + name, pkg)
    actions = struct(run = run, run_shell = run_shell, write = write, args = make_args, declare_file = declare_file)
    impl(struct(toolchains = {k: _provider(v) for k, v in bindings.items()}, actions = actions, files = struct(**files), file = struct(**single), executable = struct(**single), attr = struct(**attrs), outputs = struct(out = file(out, pkg))))
    if not any([out in cmd["outputs"] for cmd in commands]):
        fail("missing declared output " + out)
    return commands
platform_common = struct(ToolchainInfo = struct)

def provider(doc = None, **kwargs):
    def make(**values):
        return struct(**values)
    return make

def package_name():
    return forge_label(":_")[2:-2]

def forge_with_cfg(base):
    def shifted(*args, **kwargs):
        def build():
            return (builtin("unsupported_transition"), None)
        return struct(build = build)
    return struct(set = shifted, extend = shifted)

def forge_with_or(mapping):
    pairs = {}
    for key, value in mapping.items():
        for label in ([key] if type(key) == "string" else key):
            pairs[label] = value
    return select(pairs)

def macro(implementation, attrs, **kwargs):
    empty = {"string": "", "bool": False, "int": 0, "string_list": [], "label_list": []}
    def call(name, visibility = None, **kw):
        values = {k: v[1] if v[1] != None else empty.get(v[0]) for k, v in attrs.items()}
        values.update(kw)
        implementation(name = name, visibility = visibility, **values)
    return call

def forge_strip_from_pkg(path = ""):
    return path
