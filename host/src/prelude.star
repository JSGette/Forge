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

def _runfiles(files = [], transitive_files = None):
    contents = depset(files, transitive = [transitive_files] if transitive_files != None else [])
    def merge(other):
        return _runfiles(transitive_files = depset(transitive = [contents, other.files]))
    def merge_all(others):
        return _runfiles(transitive_files = depset(transitive = [contents] + [item.files for item in others]))
    return struct(files = contents, merge = merge, merge_all = merge_all)

def OutputGroupInfo(**fields):
    return struct(_forge_provider = OutputGroupInfo, _forge_groups = fields, **fields)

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

def _as_list(value):
    return value.to_list() if hasattr(value, "to_list") else value

def depset(direct = [], order = "default", transitive = []):
    if order not in ["default", "preorder", "postorder", "topological"]:
        fail("unknown depset order " + order)
    children = []
    for dep in transitive:
        if order != "default" and dep.order not in ["default", order]:
            fail("incompatible depset orders")
        children.append(dep.to_list())
    values = []
    seen = {}
    if order == "topological":
        groups = [reversed(group) for group in reversed(children)] + [reversed(direct)]
    elif order == "preorder":
        groups = [direct] + children
    else:
        groups = children + [direct]
    for group in groups:
        for value in group:
            key = value.path if hasattr(value, "path") else value
            if key not in seen:
                seen[key] = True
                values.append(value)
    if order == "topological":
        values = list(reversed(values))
    def to_list():
        return list(values)
    return struct(order = order, to_list = to_list)

def builtin(kind):
    def register(*args, **kwargs):
        forge_record(kind, kwargs, {}, None)
    return register

def attribute(kind):
    def make(default = None, **kwargs):
        return (kind, default, kwargs.get("mandatory", False))
    return make

attr = struct(**{k: attribute(k) for k in ["label", "label_list", "output", "output_list", "string", "bool", "int", "string_list", "int_list", "string_dict", "string_list_dict"]})

def rule(implementation, attrs = {}, **kwargs):
    origin, func, kind = forge_definition(implementation)
    schema = {k: a[0] for k, a in attrs.items()}
    defaults = {k: a[1] for k, a in attrs.items() if a[1] != None}
    def register(**kw):
        values = dict(defaults)
        values.update(kw)
        for key, spec in attrs.items():
            if spec[2] and values.get(key) == None:
                fail("missing mandatory attribute " + key + " for " + kw["name"])
        if kwargs.get("test"):
            values["_forge_test"] = True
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
    short = p.removeprefix("bazel-out/forge/bin/")
    base = p.split("/")[-1]
    return struct(
        path = p,
        short_path = short,
        dirname = p.rpartition("/")[0],
        basename = base,
        extension = base.rpartition(".")[2] if "." in base else "",
        is_source = short == p,
        is_directory = False,
        owner = struct(package = owner),
    )

def path(x):
    return x.path if hasattr(x, "path") else str(x)

def make_args():
    items = []
    def add(arg_name_or_value, value = None, format = None):
        if value == None:
            value = arg_name_or_value
        else:
            items.append(arg_name_or_value)
        items.append(format % path(value) if format != None else path(value))
        return result_args
    def convert(seq, map_each, format_each, uniquify):
        result = []
        seen = {}
        for x in _as_list(seq):
            mapped = map_each(x) if map_each else x
            if mapped == None:
                continue
            for v in (mapped if type(mapped) == "list" else [mapped]):
                word = path(v)
                if format_each != None:
                    word = format_each % word
                if not uniquify or word not in seen:
                    result.append(word)
                    seen[word] = True
        return result
    def add_all(arg_name_or_values, values = None, map_each = None, format_each = None, before_each = None, omit_if_empty = True, uniquify = False, terminate_with = None, **kwargs):
        words = convert(arg_name_or_values if values == None else values, map_each, format_each, uniquify)
        if not words and omit_if_empty:
            return result_args
        if values != None:
            items.append(arg_name_or_values)
        for word in words:
            if before_each != None:
                items.append(before_each)
            items.append(word)
        if terminate_with != None:
            items.append(terminate_with)
        return result_args
    def add_joined(arg_name_or_values, values = None, *, join_with, map_each = None, format_each = None, format_joined = None, omit_if_empty = True, uniquify = False, **kwargs):
        words = convert(arg_name_or_values if values == None else values, map_each, format_each, uniquify)
        if not words and omit_if_empty:
            return result_args
        if values != None:
            items.append(arg_name_or_values)
        text = join_with.join(words)
        items.append(format_joined % text if format_joined != None else text)
        return result_args
    result_args = struct(items = items, add = add, add_all = add_all, add_joined = add_joined)
    return result_args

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

def record_commands(impl, schema, values, inputs, directory, pkg, owners, bindings, edges, label, providers, variables):
    files = {}
    single = {}
    target = struct(name = label.rsplit(":", 1)[1], package = pkg)
    attrs = {"name": target.name}
    outputs = {}
    declared = {}
    bin_dir = "bazel-out/forge/bin"
    def declare_file(name, sibling = None):
        if any([part in ["", ".", ".."] for part in name.split("/")]):
            fail("invalid output name " + name)
        parent = directory
        if sibling != None:
            if sibling.owner.package != pkg:
                fail("sibling must belong to the same package")
            relative = sibling.short_path.rpartition("/")[0]
            parent = bin_dir + ("/" + relative if relative else "")
        result = file((parent + "/" if parent else "") + name, pkg)
        if result.path in declared:
            fail("duplicate declared output " + result.path)
        declared[result.path] = result
        return result
    for k, kind in schema.items():
        if kind in ["label", "label_list"]:
            files[k] = [file(p, owners.get(p, "")) for p in inputs.get(k, [])]
            targets = []
            for edge in edges.get(k, []):
                info = dict(providers.get(edge["key"], {}))
                if DefaultInfo not in info:
                    target_files = [file(p, owners.get(p, "")) for p in edge["files"]]
                    runtime = target_files + [file(p, owners.get(p, "")) for p in edge.get("runfiles", [])]
                    info[DefaultInfo] = DefaultInfo(files = depset(target_files), default_runfiles = _runfiles(runtime))
                targets.append(info)
            attrs[k] = targets if kind == "label_list" else (targets[0] if targets else None)
            if kind == "label":
                single[k] = files[k][0] if len(files[k]) == 1 else None
        elif kind == "output":
            outputs[k] = declare_file(values[k]) if values.get(k) != None else None
        elif kind == "output_list":
            outputs[k] = [declare_file(name) for name in values.get(k, [])]
        else:
            empty = {"string": "", "bool": False, "int": 0, "string_list": [], "int_list": [], "string_dict": {}, "string_list_dict": {}}
            attrs[k] = values.get(k, empty.get(kind))
    def expand_location(input, targets = [], short_paths = False):
        # Label resolution has already happened on the dependency edges.
        locations = {edge.get("spec", edge["key"]): edge["files"] for entries in edges.values() for edge in entries}
        parts = input.split("$(")
        text = parts[0]
        for part in parts[1:]:
            expression, close, rest = part.partition(")")
            mode, space, spec = expression.partition(" ")
            if mode not in ["location", "locations"] or not space or not close:
                text += "$(" + part
                continue
            spec = spec.strip()
            if not spec.startswith("//") and not spec.startswith("@"):
                spec = "//" + pkg + ":" + spec.lstrip(":")
            elif spec.startswith("//") and ":" not in spec:
                spec += ":" + spec.split("/")[-1]
            if spec not in locations:
                fail("undeclared location " + spec)
            paths = locations[spec]
            if mode == "location" and len(paths) != 1:
                fail("location requires one file for " + spec)
            text += " ".join([p.removeprefix(bin_dir + "/") if short_paths else p for p in paths]) + rest
        return text
    predeclared = list(declared.values())
    commands = []
    def flatten(arguments):
        argv = []
        for arg in arguments:
            if hasattr(arg, "items"):
                argv.extend(arg.items)
            else:
                argv.append(path(arg))
        return argv
    def run(executable, arguments = [], outputs = [], mnemonic = "Run", env = {}, inputs = [], tools = [], **kwargs):
        commands.append(dict(mnemonic = mnemonic, argv = [path(executable)] + flatten(arguments), env = env, inputs = [path(executable)] + [path(x) for x in list(_as_list(inputs)) + list(_as_list(tools))], outputs = [path(p) for p in outputs]))
    def run_shell(command, outputs, env = {}, mnemonic = "RunShell", arguments = [], inputs = [], tools = [], **kwargs):
        commands.append(dict(mnemonic = mnemonic, shell = command, arguments = flatten(arguments), env = env, inputs = [path(x) for x in list(_as_list(inputs)) + list(_as_list(tools))], outputs = [path(p) for p in outputs]))
    def write(output, content, is_executable = False):
        text = "\n".join(content.items) + "\n" if hasattr(content, "items") else content
        commands.append(dict(mnemonic = "Write", text = text, executable = is_executable, outputs = [path(output)]))
    def expand_template(template, output, substitutions = {}, is_executable = False):
        commands.append(dict(mnemonic = "TemplateExpand", template = template.path, inputs = [template.path], substitutions = substitutions, executable = is_executable, outputs = [output.path]))
    actions = struct(run = run, run_shell = run_shell, write = write, args = make_args, declare_file = declare_file, expand_template = expand_template)
    result = impl(struct(
        label = target,
        var = variables,
        bin_dir = struct(path = bin_dir),
        genfiles_dir = struct(path = bin_dir),
        toolchains = {k: _provider(v) for k, v in bindings.items()},
        actions = actions,
        runfiles = _runfiles,
        expand_location = expand_location,
        files = struct(**files),
        file = struct(**single),
        executable = struct(**single),
        attr = struct(**attrs),
        outputs = struct(**outputs),
    ))
    provided = {}
    if type(result) == "struct":
        result = [result]
    for value in (result or []):
        if not hasattr(value, "_forge_provider"):
            continue
        key = value._forge_provider
        if key in provided:
            fail("duplicate provider on " + label)
        provided[key] = value
    groups = getattr(provided.get(OutputGroupInfo), "_forge_groups", {})
    group_files = {name: [f.path for f in _as_list(files)] for name, files in groups.items()}
    default = provided.get(DefaultInfo)
    executable = getattr(default, "executable", None)
    defaults = getattr(default, "files", None)
    if defaults == None:
        defaults = predeclared or ([executable] if executable != None else ([] if groups else declared.values()))
    defaults = list(_as_list(defaults))
    if executable != None and executable.path not in [f.path for f in defaults]:
        defaults.append(executable)
    runtime = getattr(default, "runfiles", None) or getattr(default, "default_runfiles", None)
    if values.get("_forge_test") and executable == None:
        fail("test rule requires DefaultInfo(executable=...) for " + label)
    provided[DefaultInfo] = DefaultInfo(files = depset(defaults), executable = executable, default_runfiles = runtime or _runfiles())
    providers[label] = provided
    return dict(
        commands = commands,
        groups = group_files,
        declared = declared.keys(),
        predeclared = [f.path for f in predeclared],
        defaults = [f.path for f in defaults],
        executable = executable.path if executable != None else None,
        runfiles = [f.path for f in runtime.files.to_list()] if runtime != None else None,
    )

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
