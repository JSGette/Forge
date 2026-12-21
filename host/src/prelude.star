# The BUILD surface. All callbacks run in the current package's evaluator.
def ignore(*args, **kwargs):
    pass

package = ignore
visibility = ignore
exports_files = ignore
licenses = ignore
distribs = ignore
def DefaultInfo(**fields):
    return struct(_forge_provider = DefaultInfo, **fields)

def transition(implementation, inputs, outputs):
    def apply(attr):
        settings = {"//command_line_option:platforms": [forge_platform()]}
        changed = implementation({key: settings[key] for key in inputs}, attr)
        if type(changed) != "dict" or sorted(changed.keys()) != sorted(outputs):
            fail("transition must return one configuration with the declared outputs")
        if outputs != ["//command_line_option:platforms"]:
            fail("only platform transitions are supported")
        value = changed[outputs[0]]
        if type(value) != "list" or len(value) != 1:
            fail("expected one target platform")
        return value[0]
    return apply

def depset(direct = [], transitive = [], **kwargs):
    return direct + [x for dep in transitive for x in dep]

def builtin(kind):
    def register(*args, **kwargs):
        forge_record(kind, kwargs, {}, None)
    return register

def attribute(kind):
    def make(default = None, **kwargs):
        return (kind, default)
    return make

attr = struct(**{k: attribute(k) for k in ["label", "label_list", "output", "output_list", "string", "bool", "int", "string_list", "int_list", "string_dict", "string_list_dict"]})

def rule(implementation, attrs = {}, **kwargs):
    origin, func, kind = forge_definition(implementation)
    schema = {k: a[0] for k, a in attrs.items()}
    defaults = {k: a[1] for k, a in attrs.items() if a[1] != None}
    def register(**kw):
        values = dict(defaults)
        values.update(kw)
        if kwargs.get("toolchains"):
            values["toolchains"] = kwargs["toolchains"]
        if kwargs.get("cfg") != None:
            values["_forge_platform"] = kwargs["cfg"](struct(**values))
        forge_record(kind, values, schema, (origin, func))
    return register

def select(options, no_match_error = ""):
    keys = forge_select(options.keys())
    if keys:
        if any([options[k] != options[keys[0]] for k in keys[1:]]):
            fail("ambiguous select: " + str(keys))
        return options[keys[0]]
    if "//conditions:default" in options:
        return options["//conditions:default"]
    fail(no_match_error or ("no host selection in " + str(options.keys())))

def glob(include, exclude = [], allow_empty = True, **kwargs):
    result = forge_glob(include, exclude)
    if not result and not allow_empty:
        fail("glob matched no files: " + str(include))
    return result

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

def record_commands(impl, schema, values, inputs, out, pkg, owners, bindings, edges, label, providers, variables):
    files = {}
    single = {}
    attrs = {}
    for k, kind in schema.items():
        if kind in ["label", "label_list"]:
            files[k] = [file(p, owners[p]) for p in inputs.get(k, [])]
            targets = [providers.get(key, {}) for key in edges.get(k, [])]
            attrs[k] = targets if kind == "label_list" else (targets[0] if targets else None)
            if kind == "label" and files[k]:
                single[k] = files[k][0]
        else:
            attrs[k] = values.get(k)
    commands = []
    def flatten(arguments):
        argv = []
        for arg in arguments:
            if hasattr(arg, "items"):
                argv.extend([path(x) for x in arg.items])
            else:
                argv.append(path(arg))
        return argv
    def run(executable, arguments = [], outputs = [], mnemonic = "Run", env = {}, **kwargs):
        commands.append(dict(mnemonic = mnemonic, argv = [path(executable)] + flatten(arguments), env = env, outputs = [path(p) for p in outputs]))
    def run_shell(command, outputs, env = {}, mnemonic = "RunShell", arguments = [], **kwargs):
        commands.append(dict(mnemonic = mnemonic, shell = command, arguments = flatten(arguments), env = env, outputs = [path(p) for p in outputs]))
    def write(output, content, is_executable = False):
        commands.append(dict(mnemonic = "Write", text = content, executable = is_executable, outputs = [path(output)]))
    declared = []
    def declare_file(name, sibling = None):
        if any([part in ["", ".", ".."] for part in name.split("/")]):
            fail("invalid output name " + name)
        directory = sibling.path.rsplit("/", 1)[0] if sibling != None else "bazel-out/forge/bin" + ("/" + pkg if pkg else "")
        result = file(directory + "/" + name, pkg)
        declared.append(result)
        return result
    actions = struct(run = run, run_shell = run_shell, write = write, args = make_args, declare_file = declare_file)
    target = struct(name = label.rsplit(":", 1)[1], package = pkg)
    result = impl(struct(label = target, var = variables, toolchains = {k: _provider(v) for k, v in bindings.items()}, actions = actions, files = struct(**files), file = struct(**single), executable = struct(**single), attr = struct(**attrs), outputs = struct(out = file(out, pkg))))
    provided = {}
    for value in (result or []):
        if not hasattr(value, "_forge_provider"):
            continue
        key = value._forge_provider
        if key in provided:
            fail("duplicate provider on " + label)
        provided[key] = value
    if "out" not in values and "outs" not in values and declared:
        defaults = getattr(provided.get(DefaultInfo), "files", declared)
        if len(defaults) != 1 or defaults[0].path not in [f.path for f in declared]:
            fail("expected one declared default output for " + label)
        out = defaults[0].path
    if DefaultInfo not in provided:
        provided[DefaultInfo] = DefaultInfo(files = depset([file(out, pkg)]))
    providers[label] = provided
    if not any([out in cmd["outputs"] for cmd in commands]):
        fail("missing declared output " + out)
    return dict(commands = commands, output = out)
platform_common = struct(ToolchainInfo = struct)

def provider(doc = None, fields = None, **kwargs):
    factory = []
    def make(**values):
        if fields != None:
            for field in values:
                if field not in fields:
                    fail("undeclared provider field " + field)
        return struct(_forge_provider = factory[0], **values)
    factory.append(make)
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
