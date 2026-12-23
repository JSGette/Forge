# The BUILD surface. All callbacks run in the current package's evaluator.
def ignore(*args, **kwargs):
    pass

def package(default_package_metadata = None, default_applicable_licenses = None, **kwargs):
    forge_package(default_package_metadata if default_package_metadata != None else (default_applicable_licenses or []))

# A .bzl file may export both BUILD rules and repository definitions.
# Repository instantiation is confined to the module evaluator.
def repository_rule(implementation, **kwargs):
    def instantiate(**attrs):
        fail("repository rules can only be instantiated during module resolution")
    return instantiate

def module_extension(implementation, tag_classes = {}, **kwargs):
    return struct(implementation = implementation, tags = tag_classes)

def tag_class(attrs = {}, **kwargs):
    return attrs

visibility = ignore
exports_files = ignore
licenses = ignore
distribs = ignore
def _runfiles(files = [], transitive_files = None):
    contents = depset(files, transitive = [transitive_files] if transitive_files != None else [])
    def merge(other):
        return _runfiles(transitive_files = depset(transitive = [contents, other.files]))
    def merge_all(others):
        return _runfiles(transitive_files = depset(transitive = [contents] + [item.files for item in others]))
    return struct(files = contents, merge = merge, merge_all = merge_all)

def OutputGroupInfo(**fields):
    return struct(_forge_provider = OutputGroupInfo, _forge_groups = fields, **fields)

AnalysisFailureInfo = provider(fields = ["causes"])
AnalysisTestResultInfo = provider(fields = ["success", "message"])

def analysis_test_transition(settings):
    def apply(attr):
        fail("analysis test transitions are unsupported")
    return apply

def transition(implementation, inputs, outputs):
    platform = "//command_line_option:platforms"
    if outputs != [platform] or any([key != platform for key in inputs]):
        origin, func, _ = forge_definition(implementation)
        return struct(_setting_transition = dict(origin = origin, func = func, inputs = inputs, outputs = outputs))
    def apply(attr):
        settings = {"//command_line_option:platforms": [forge_platform()]}
        changed = implementation({key: settings[key] for key in inputs}, attr)
        if type(changed) != "dict" or sorted(changed.keys()) != sorted(outputs):
            fail("transition must return one configuration with the declared outputs")
        value = changed[outputs[0]]
        if type(value) != "list" or len(value) != 1:
            fail("expected one target platform")
        return value[0]
    return apply

def label_flag(name, build_setting_default, **kwargs):
    forge_record("alias", dict(name = name, actual = build_setting_default, _forge_label_setting = True), {}, None)

def apply_transition(impl, settings, label_keys, output_keys, attrs):
    for key in label_keys:
        settings[key] = forge_label_value(settings[key])
    changed = impl(settings, struct(**attrs))
    if type(changed) != "dict" or sorted(changed.keys()) != sorted(output_keys):
        fail("transition must return one configuration with the declared outputs")
    return changed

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
        if kwargs.get("_forge_display"):
            return "<built-in rule " + kind + ">"
        forge_record(kind, kwargs, {}, None)
    return register

def aspect(implementation, attr_aspects = [], **kwargs):
    origin, func, _ = forge_definition(implementation)
    unsupported = [k for k in kwargs if kwargs[k] and k not in ["doc", "provides", "apply_to_generating_rules"]]
    return dict(origin = origin, func = func, propagate = attr_aspects, unsupported = unsupported)

def attribute(kind):
    def make(default = None, **kwargs):
        # Relative label defaults belong to the .bzl defining the attribute.
        if kind == "label" and type(default) == "string" and default:
            default = forge_label(default)
        elif kind == "label_list" and type(default) == "list":
            default = [forge_label(str(item)) for item in default]
        elif kind == "string_keyed_label_dict" and type(default) == "dict":
            default = {key: forge_label(str(value)) for key, value in default.items()}
        return (kind, default, kwargs.get("mandatory", False), kwargs.get("aspects", []), getattr(kwargs.get("cfg"), "_setting_transition", None))
    return make

attr = struct(**{k: attribute(k) for k in ["label", "label_list", "label_keyed_string_dict", "string_keyed_label_dict", "output", "output_list", "string", "bool", "int", "string_list", "int_list", "string_dict", "string_list_dict"]})

def _setting(kind):
    def declare(flag = False, **kwargs):
        return struct(kind = kind, flag = flag)
    return declare

def exec_group(toolchains = [], exec_compatible_with = []):
    return struct(toolchains = toolchains, exec_compatible_with = exec_compatible_with)

def _target():
    return None

def _none():
    def reset(attr):
        fail("config.none transitions are unsupported")
    return reset

def _exec(exec_group = None):
    return struct(exec_group = exec_group)

def configuration_field(fragment, name):
    if (fragment, name) == ("apple", "xcode_config_label"):
        return Label("@bazel_tools//tools/osx:current_xcode_config")
    return struct(_configuration_field = fragment + "." + name)

def _toolchain_type(name, mandatory = True):
    return struct(toolchain_type = str(name), mandatory = mandatory)

def _feature_flag_transition(attribute):
    return struct(_feature_flag_attribute = attribute)

config_common = struct(
    config_feature_flag_transition = _feature_flag_transition,
    toolchain_type = _toolchain_type,
    FeatureFlagInfo = provider(fields = ["value", "is_valid_value"]),
)
# Test suites can share a BUILD package with production targets. Preserve
# the declaration, but reject analysis-test execution when actually selected.
def _analysis_test(name, implementation, attrs = {}, attr_values = {}, fragments = []):
    values = dict(attr_values)
    values.update(name = name, _forge_test = True, _forge_unsupported = "analysis test execution")
    forge_record("analysis_test", values, {k: spec[0] for k, spec in attrs.items()}, None)

testing = struct(ExecutionInfo = provider(fields = ["requirements", "exec_group"]), analysis_test = _analysis_test)
config = struct(exec = _exec, target = _target, none = _none, **{k: _setting(k) for k in ["int", "bool", "string", "string_list"]})

def _requirements(toolchains, constraints = []):
    required = {}
    for ty in toolchains:
        key = str(getattr(ty, "toolchain_type", ty))
        required[key] = required.get(key, False) or getattr(ty, "mandatory", True)
    return dict(types = required.keys(), optional = [ty for ty in required if not required[ty]], constraints = constraints)

def rule(implementation, attrs = {}, **kwargs):
    origin, func, kind = forge_definition(implementation)
    schema = {k: a[0] for k, a in attrs.items()}
    implicit = kwargs.get("outputs") or {}
    if type(implicit) == "dict":
        for key in implicit:
            if key in schema:
                fail("output conflicts with attribute " + key)
            schema[key] = "output"
    defaults = {k: a[1] for k, a in attrs.items() if a[1] != None}
    computed = {k: forge_default_parameters(v) for k, v in defaults.items() if type(v) == "function"}
    aspects = {k: a[3] for k, a in attrs.items() if a[3]}
    transitions = {k: a[4] for k, a in attrs.items() if len(a) > 4 and a[4] != None}
    setting = kwargs.get("build_setting")
    if setting != None:
        schema["build_setting_default"] = setting.kind
    def register(**kw):
        if kw.get("_forge_display"):
            return "<rule " + kind + ">"
        if kw.get("_forge_inherit_attrs"):
            return {k: spec for k, spec in attrs.items() if not k.startswith("_")}
        values = dict(defaults)
        if type(implicit) != "dict":
            values["_forge_unsupported"] = "output callback"
        else:
            for key, pattern in implicit.items():
                if key in kw:
                    fail("cannot override implicit output " + key)
                value = pattern.replace("%{name}", kw["name"])
                if "%{" in value:
                    values["_forge_unsupported"] = "output pattern " + pattern
                else:
                    values[key] = value
        if kwargs.get("exec_groups"):
            values["_forge_exec_groups"] = {
                name: _requirements(group.toolchains, group.exec_compatible_with)
                for name, group in kwargs["exec_groups"].items()
            }
        values.update({k: v for k, v in kw.items() if v != None})
        for key, params in computed.items():
            if kw.get(key) != None:
                continue
            args = {}
            for param in params:
                if param == "name":
                    args[param] = kw["name"]
                    continue
                if param == "tags":
                    args[param] = values.get("tags", [])
                    continue
                if param not in attrs or type(values.get(param)) == "function":
                    fail("invalid computed default dependency " + param + " for " + key)
                args[param] = values.get(param, {"bool": False, "int": 0, "string": "", "string_list": [], "label_list": []}.get(schema[param]))
            values[key] = defaults[key](**args)
        for key, spec in attrs.items():
            if hasattr(values.get(key), "_configuration_field"):
                values["_forge_unsupported"] = "configuration field " + values[key]._configuration_field
                values[key] = None
            if spec[2] and values.get(key) == None:
                fail("missing mandatory attribute " + key + " for " + kw["name"])
        if aspects:
            values["_forge_aspects"] = aspects
        if setting != None:
            value = values.get("build_setting_default")
            # Bazel's boolean attribute conversion accepts integer 0 and 1.
            if setting.kind == "bool" and type(value) == "int" and value in [0, 1]:
                value = value == 1
                values["build_setting_default"] = value
            valid = type(value) == setting.kind
            if setting.kind == "string_list":
                valid = type(value) == "list" and all([type(x) == "string" for x in value])
            if not valid:
                fail("expected " + setting.kind + " build_setting_default for " + kw["name"])
        if kwargs.get("test"):
            values["_forge_test"] = True
        if kwargs.get("toolchains"):
            default_group = _requirements(kwargs["toolchains"])
            values["toolchains"] = default_group["types"]
            values["_forge_optional_toolchains"] = default_group["optional"]
        if transitions:
            values["_forge_attr_transitions"] = transitions
        if kwargs.get("cfg") != None and "_forge_unsupported" not in values:
            if hasattr(kwargs["cfg"], "_setting_transition"):
                values["_forge_transition"] = kwargs["cfg"]._setting_transition
            elif hasattr(kwargs["cfg"], "_feature_flag_attribute"):
                values["_forge_unsupported"] = "feature flag transition via " + kwargs["cfg"]._feature_flag_attribute
            else:
                values["_forge_platform"] = kwargs["cfg"](struct(**values))
        forge_record(kind, values, schema, (origin, func))
    return register

def select(options, no_match_error = ""):
    options = {str(key): value for key, value in options.items()}
    keys = forge_select(options.keys())
    if keys:
        if any([options[k] != options[keys[0]] for k in keys[1:]]):
            fail("ambiguous select: " + str(keys))
        return options[keys[0]]
    if "//conditions:default" in options:
        return options["//conditions:default"]
    return forge_unmatched_select(no_match_error or ("no host selection in " + str(options.keys())))

def glob(include, exclude = [], allow_empty = True, **kwargs):
    result = forge_glob(include, exclude)
    if not result and not allow_empty:
        fail("glob matched no files: " + str(include))
    return result

def Label(x):
    if type(x) == "Label":
        return x
    if x.startswith("@") and "//" not in x:
        return struct(workspace_name = x[1:], workspace_root = "external/" + x[1:])
    return forge_label_value(forge_label(x))

def _owner_package(pkg):
    if pkg.startswith("_forge_external/"):
        repo, _, local = pkg.removeprefix("_forge_external/").partition("/")
        return repo, local
    return "", pkg

def _short_path(path):
    relative = path.removeprefix("bazel-out/forge/bin/")
    if relative.startswith("_forge_external/"):
        return "../" + relative.removeprefix("_forge_external/")
    return relative

def file(p, owner):
    repo, package = _owner_package(owner)
    short = _short_path(p)
    base = p.split("/")[-1]
    return struct(
        path = p,
        short_path = short,
        dirname = p.rpartition("/")[0],
        basename = base,
        extension = base.rpartition(".")[2] if "." in base else "",
        is_source = not p.startswith("bazel-out/forge/bin/"),
        is_directory = False,
        owner = struct(package = package, workspace_name = repo, repo_name = repo, workspace_root = "external/" + repo if repo else ""),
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

def _edge_info(edge, providers, owners):
    info = dict(providers.get(edge["key"], {}))
    if "constraint" in edge:
        info[platform_common.ConstraintValueInfo] = platform_common.ConstraintValueInfo(label = forge_label_value(edge["constraint"]))
    if DefaultInfo not in info:
        target_files = [file(p, owners.get(p, "")) for p in edge["files"]]
        runtime = target_files + [file(p, owners.get(p, "")) for p in edge.get("runfiles", [])]
        info[DefaultInfo] = DefaultInfo(files = depset(target_files), default_runfiles = _runfiles(runtime))
    return info

def _edge_target(label, info):
    return forge_target(label, info, getattr(info[DefaultInfo], "files", depset()))

def _is_tool_configuration():
    return False

# Compute provider-only aspects in dependency order. Their providers are
# visible through the annotated edge, never in the base target's provider set.
def apply_aspect(impl, nodes, providers, owners):
    results = {}
    for node in nodes:
        attrs = dict(node["attrs"])
        for name, edges in node["edges"].items():
            targets = []
            for edge in edges:
                info = _edge_info(edge, providers, owners)
                if name in node["propagate"]:
                    info.update(results.get(edge["key"], {}))
                targets.append(_edge_target(edge["label"], info))
            kind = node["schema"].get(name)
            if kind == "label_keyed_string_dict":
                attrs[name] = dict(zip(targets, attrs[name].values()))
            elif kind == "string_keyed_label_dict":
                attrs[name] = dict(zip(attrs[name].keys(), targets))
            elif kind == "label" or (kind == None and type(attrs.get(name)) == "string"):
                attrs[name] = targets[0] if targets else None
            else:
                attrs[name] = targets
        label = node["label"]
        attrs["name"] = label.rsplit(":", 1)[1]
        ctx = struct(
            label = label,
            bin_dir = struct(path = "bazel-out/forge/bin"),
            configuration = struct(is_tool_configuration = _is_tool_configuration),
            rule = struct(kind = node["kind"], attr = struct(**attrs)),
        )
        base = _edge_info(dict(key = label, files = node["files"]), providers, owners)
        provided = {}
        for value in (impl(_edge_target(label, base), ctx) or []):
            key = value._forge_provider
            if key in provided or key in base:
                fail("duplicate aspect provider on " + label)
            provided[key] = value
        results[label] = provided
    return results

def record_commands(impl, schema, values, inputs, directory, pkg, owners, bindings, edges, label, providers, variables, aspects):
    files = {}
    single = {}
    repo, package = _owner_package(pkg)
    visible_label = values.get("_forge_original_label", label)
    target = forge_label_value("@@" + repo + "//" + package + ":" + visible_label.rsplit(":", 1)[1] if repo else visible_label)
    attrs = {"name": target.name}
    outputs = {}
    declared = {}
    bin_dir = "bazel-out/forge/bin"
    def declare_file(name, sibling = None):
        if any([part in ["", ".", ".."] for part in name.split("/")]):
            fail("invalid output name " + name)
        parent = directory
        if sibling != None:
            if sibling.owner.package != package or sibling.owner.workspace_name != repo:
                fail("sibling must belong to the same package")
            relative = sibling.path.removeprefix(bin_dir + "/").rpartition("/")[0]
            parent = bin_dir + ("/" + relative if relative else "")
        result = file((parent + "/" if parent else "") + name, pkg)
        if result.path in declared:
            fail("duplicate declared output " + result.path)
        declared[result.path] = result
        return result
    for k, kind in schema.items():
        if kind in ["label", "label_list", "label_keyed_string_dict", "string_keyed_label_dict"]:
            files[k] = [file(p, owners.get(p, "")) for p in inputs.get(k, [])]
            targets = []
            for edge in edges.get(k, []):
                info = _edge_info(edge, providers, owners)
                for results in aspects.get(k, []):
                    for key, value in results.get(edge["key"], {}).items():
                        if key in info:
                            fail("duplicate provider on " + edge["key"])
                        info[key] = value
                targets.append(_edge_target(edge["label"], info))
            if kind == "label_keyed_string_dict":
                pairs = values.get(k) or {}
                if type(pairs) != "dict" or len(targets) != len(pairs) or any([type(v) != "string" for v in pairs.values()]):
                    fail("expected label to string mapping for " + k)
                attrs[k] = dict(zip(targets, pairs.values()))
                if len(attrs[k]) != len(targets):
                    fail("duplicate label in " + k)
            elif kind == "string_keyed_label_dict":
                pairs = values.get(k) or {}
                if type(pairs) != "dict" or len(targets) != len(pairs):
                    fail("expected string to label mapping for " + k)
                attrs[k] = dict(zip(pairs.keys(), targets))
            else:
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
            text += " ".join([_short_path(p) if short_paths else p for p in paths]) + rest
        return text
    def toolchain_providers(group):
        return {k: _provider(v["provider"]) if v != None else None for k, v in group.get("types", {}).items()}
    bindings = bindings or {}
    groups = bindings.get("exec_groups", {})
    def execution(options):
        name = options.get("exec_group")
        if name == None:
            return {}
        if name not in groups:
            fail("unknown execution group " + name)
        group = groups[name]
        toolchain = options.get("toolchain")
        if toolchain != None and str(toolchain) not in group["types"]:
            fail("toolchain " + str(toolchain) + " is not declared in execution group " + name)
        return dict(exec_group = name, execution_platform = group["execution_platform"])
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
        commands.append(dict(mnemonic = mnemonic, argv = [path(executable)] + flatten(arguments), env = env, inputs = [path(executable)] + [path(x) for x in list(_as_list(inputs)) + list(_as_list(tools))], outputs = [path(p) for p in outputs], **execution(kwargs)))
    def run_shell(command, outputs, env = {}, mnemonic = "RunShell", arguments = [], inputs = [], tools = [], **kwargs):
        commands.append(dict(mnemonic = mnemonic, shell = command, arguments = flatten(arguments), env = env, inputs = [path(x) for x in list(_as_list(inputs)) + list(_as_list(tools))], outputs = [path(p) for p in outputs], **execution(kwargs)))
    def write(output, content, is_executable = False):
        text = "\n".join(content.items) + "\n" if hasattr(content, "items") else content
        commands.append(dict(mnemonic = "Write", text = text, executable = is_executable, outputs = [path(output)]))
    def expand_template(template, output, substitutions = {}, is_executable = False):
        commands.append(dict(mnemonic = "TemplateExpand", template = template.path, inputs = [template.path], substitutions = substitutions, executable = is_executable, outputs = [output.path]))
    actions = struct(run = run, run_shell = run_shell, write = write, args = make_args, declare_file = declare_file, expand_template = expand_template)
    result = impl(struct(
        label = target,
        target_platform_has_constraint = lambda value: str(value.label) in bindings.get("target_constraints", []),
        build_setting_value = values.get("build_setting_default"),
        var = variables,
        bin_dir = struct(path = bin_dir),
        genfiles_dir = struct(path = bin_dir),
        toolchains = toolchain_providers(bindings),
        exec_groups = {name: struct(toolchains = toolchain_providers(group)) for name, group in groups.items()},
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

def _template_variables(variables):
    return {"variables": variables}

_TemplateVariableInfo, _raw_template_variables = provider(fields = ["variables"], init = _template_variables)
platform_common = struct(ConstraintValueInfo = provider(fields = ["label"]), ToolchainInfo = struct, TemplateVariableInfo = _TemplateVariableInfo)

def package_name():
    return forge_label(":_").split("//", 1)[1][:-2]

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

def forge_strip_from_pkg(path = ""):
    return path

# rules_cc creates an empty compilation context when CcInfo is loaded.
def _create_header_info(header_module = None, pic_header_module = None,
                        modular_public_headers = [], modular_private_headers = [],
                        textual_headers = [], separate_module_headers = [],
                        separate_module = None, separate_pic_module = None):
    return struct(
        header_module = header_module,
        pic_header_module = pic_header_module,
        modular_public_headers = list(modular_public_headers),
        modular_private_headers = list(modular_private_headers),
        textual_headers = list(textual_headers),
        separate_module_headers = list(separate_module_headers),
        separate_module = separate_module,
        separate_pic_module = separate_pic_module,
    )

def _cc_snapshot(value):
    # Module evaluation freezes these copies with the rest of the module.
    return dict(value) if type(value) == "dict" else list(value)

def _cc_internal():
    return struct(create_header_info = _create_header_info, freeze = _cc_snapshot)

cc_common = struct(internal_DO_NOT_USE = _cc_internal)

# rules_python uses a full regular expression match for importable names.
py_internal = struct(regex_match = forge_regex_match)

InstrumentedFilesInfo = provider(fields = ["instrumented_files", "metadata_files"])

def _instrumented_files_info(ctx, source_attributes = [], dependency_attributes = [], extensions = None, metadata_files = []):
    direct = []
    transitive = []
    metadata = []
    for name in source_attributes:
        for src in getattr(ctx.files, name, []):
            if extensions == None or src.extension in extensions:
                direct.append(src)
    for name in dependency_attributes:
        deps = getattr(ctx.attr, name, None)
        if deps == None:
            continue
        for dep in (deps if type(deps) == "list" else [deps]):
            if InstrumentedFilesInfo in dep:
                transitive.append(dep[InstrumentedFilesInfo].instrumented_files)
                metadata.append(dep[InstrumentedFilesInfo].metadata_files)
    return InstrumentedFilesInfo(
        instrumented_files = depset(direct, transitive = transitive),
        metadata_files = depset(metadata_files, transitive = metadata),
    )

coverage_common = struct(instrumented_files_info = _instrumented_files_info)

# rules_cc imports Objective-C helpers even when loading non-Apple targets.
# Defer SDK lookup until a rule actually requests an Apple toolchain path.
def _apple_sdk_dir():
    fail("Apple SDK paths are unsupported")

def _apple_toolchain():
    return struct(sdk_dir = _apple_sdk_dir)

def _apple_platforms():
    names = {
        "ios": ("iPhoneOS", "iPhoneSimulator"),
        "watchos": ("WatchOS", "WatchSimulator"),
        "tvos": ("AppleTVOS", "AppleTVSimulator"),
        "visionos": ("XROS", "XRSimulator"),
    }
    result = {"macos": struct(name_in_plist = "MacOSX", platform_type = "macos", is_device = True)}
    for os, pair in names.items():
        result[os + "_device"] = struct(name_in_plist = pair[0], platform_type = os, is_device = True)
        result[os + "_simulator"] = struct(name_in_plist = pair[1], platform_type = os, is_device = False)
    return struct(**result)

apple_common = struct(
    apple_toolchain = _apple_toolchain,
    platform = _apple_platforms(),
    platform_type = struct(**{os: os for os in ["ios", "macos", "watchos", "tvos", "visionos"]}),
)

# rules_java checks for Google's legacy API while exporting java_common.
def _google_legacy_api_enabled():
    return False

def _java_internal():
    return struct(google_legacy_api_enabled = _google_legacy_api_enabled)

java_common = struct(internal_DO_NOT_USE = _java_internal)

# rules_android re-exports this namespace when loading the AAR import rule.
def _create_dex_merger_actions(*args, **kwargs):
    fail("Android DEX actions are unsupported")

android_common = struct(create_dex_merger_actions = _create_dex_merger_actions)
