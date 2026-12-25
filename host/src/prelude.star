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

def config_feature_flag(name, allowed_values, default_value = None, **kwargs):
    if default_value != None and default_value not in allowed_values:
        fail("invalid default for feature flag " + name)
    forge_record("config_feature_flag", dict(kwargs, name = name, allowed_values = allowed_values, build_setting_default = default_value), {"build_setting_default":"string", "allowed_values":"string_list"}, None)

def label_flag(name, build_setting_default, **kwargs):
    forge_record("alias", dict(name = name, actual = build_setting_default, _forge_label_setting = True), {}, None)

def _empty_attr(kind):
    return {"string": "", "bool": False, "int": 0, "string_list": [], "int_list": [], "string_dict": {}, "string_list_dict": {}}.get(kind)

def _transition_attrs(attrs, schema):
    result = {key:_empty_attr(kind) for key,kind in schema.items()}
    result.update(attrs)
    return struct(**result)

def apply_transition(impl, settings, label_keys, output_keys, attrs, schema):
    for key in label_keys:
        settings[key] = forge_label_value(settings[key])
    changed = impl(settings, _transition_attrs(attrs, schema))
    if type(changed) != "dict" or sorted(changed.keys()) != sorted(output_keys):
        fail("transition must return one configuration with the declared outputs")
    return changed

def _as_list(value):
    return value.to_list() if hasattr(value, "to_list") else value

def builtin(kind):
    def register(*args, **kwargs):
        if kwargs.get("_forge_display"):
            return "<built-in rule " + kind + ">"
        forge_record(kind, kwargs, {}, None)
    return register

def aspect(implementation, attr_aspects = [], required_providers = [], required_aspect_providers = [], toolchains_aspects = [], toolchains = [], attrs = {}, fragments = [], **kwargs):
    origin, func = forge_aspect_definition(struct(impl = implementation, required = required_providers, previous = required_aspect_providers))
    unsupported = [k for k in kwargs if kwargs[k] and k not in ["doc", "provides", "apply_to_generating_rules"]]
    # Cross-platform aspects may declare apple for their Xcode label.
    # Reading an unimplemented fragment field still fails at use.
    unsupported.extend(["fragment " + name for name in fragments if name not in ["cpp", "proto", "java", "apple"]])
    requirements = _requirements(toolchains) if toolchains else None
    if requirements:
        requirements["owner"] = forge_label(":_")
    return dict(origin = origin, func = func, attrs = attrs, requirements = requirements, propagate = attr_aspects, toolchains = [str(x) for x in toolchains_aspects], unsupported = unsupported)

def attribute(kind):
    def make(default = None, **kwargs):
        # Relative label defaults belong to the .bzl defining the attribute.
        if kind == "label" and type(default) == "string" and default:
            default = forge_label(default)
        elif kind == "label_list" and type(default) == "list":
            default = [forge_label(str(item)) for item in default]
        elif kind == "string_keyed_label_dict" and type(default) == "dict":
            default = {key: forge_label(str(value)) for key, value in default.items()}
        spec = (kind, default, kwargs.get("mandatory", False), kwargs.get("aspects", []), getattr(kwargs.get("cfg"), "_setting_transition", None))
        if kind == "label" and str(default).lstrip("@") == "bazel_tools//tools/jdk:java_plugins_flag_alias" and kwargs.get("providers"):
            return spec + (kwargs["providers"][0],)
        if kind == "label" and kwargs.get("allow_single_file"):
            return spec + (None, True)
        return spec
    return make

attr = struct(**{k: attribute(k) for k in ["label", "label_list", "label_keyed_string_dict", "string_keyed_label_dict", "output", "output_list", "string", "bool", "int", "string_list", "int_list", "string_dict", "string_list_dict"]})

# Test suites can share a BUILD package with production targets. Preserve
# the declaration, but reject analysis-test execution when actually selected.
def _analysis_test(name, implementation, attrs = {}, attr_values = {}, fragments = []):
    values = dict(attr_values)
    values.update(name = name, _forge_test = True, _forge_unsupported = "analysis test execution")
    forge_record("analysis_test", values, {k: spec[0] for k, spec in attrs.items()}, None)

testing = struct(ExecutionInfo = provider(fields = ["requirements", "exec_group"]), analysis_test = _analysis_test)

def _requirements(toolchains, constraints = []):
    required = {}
    for ty in toolchains:
        key = str(getattr(ty, "toolchain_type", ty))
        required[key] = required.get(key, False) or getattr(ty, "mandatory", True)
    return dict(types = required.keys(), optional = [ty for ty in required if not required[ty]], constraints = constraints)

def rule(implementation, attrs = {}, **kwargs):
    origin, func, kind = forge_definition(implementation)
    toolchain_owner = forge_label(":_") if kwargs.get("toolchains") or kwargs.get("exec_groups") else None
    attrs = dict(attrs)
    for sub in kwargs.get("subrules", []):
        for name, spec in sub(_forge_declaration = True).items():
            if not name.startswith("_") or "_forge_sr" + name in attrs:
                fail("invalid or duplicate subrule dependency " + name)
            attrs["_forge_sr" + name] = spec
    # Resolve each aspect's private defaults in the dependency graph
    # without sharing names with the consuming rule or another aspect.
    aspects = {}
    for field, attr_spec in list(attrs.items()):
        for spec in attr_spec[3]:
            aspect = dict(spec)
            names = {}
            for name, value in aspect.pop("attrs", {}).items():
                if not name.startswith("_") and name in attrs:
                    names[name] = name
                    continue
                internal = "_forge_aspect_input_" + str(len(attrs))
                if internal in attrs:
                    fail("reserved aspect input " + internal)
                names[name] = internal
                attrs[internal] = value
            aspect["inputs"] = names
            aspects.setdefault(field, []).append(aspect)
    # The plugin flag alias exposes an empty JavaPluginInfo when no
    # processors are configured. Preserve the declaring module's provider
    # identity instead of constructing a separate builtin provider.
    plugin_flags = {k: a[5] for k, a in attrs.items() if len(a) > 5 and a[5] != None}
    if plugin_flags:
        origin, func = forge_aspect_definition(struct(impl = implementation, plugin_flags = plugin_flags))
    schema = {k: a[0] for k, a in attrs.items()}
    implicit = kwargs.get("outputs") or {}
    if type(implicit) == "dict":
        for key in implicit:
            if key in schema:
                fail("output conflicts with attribute " + key)
            schema[key] = "output"
    defaults = {k: a[1] for k, a in attrs.items() if a[1] != None}
    computed = {k: forge_default_parameters(v) for k, v in defaults.items() if type(v) == "function"}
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
        # External defaults have already been qualified by attribute().
        # Keep a root module label anchored there when this rule is used
        # from a different repository. Explicit arguments belong to the caller.
        if defaults and forge_label(":_").startswith("@@"):
            for name, value in defaults.items():
                if schema[name] == "label" and str(value).startswith("//"):
                    values[name] = "@@" + str(value)
                elif schema[name] == "label_list" and type(value) == "list":
                    values[name] = ["@@" + v if v.startswith("//") else v for v in value]
                elif schema[name] == "string_keyed_label_dict" and type(value) == "dict":
                    values[name] = {k: "@@" + v if v.startswith("//") else v for k, v in value.items()}
        # The common BUILD attribute supplies make variables. Toolchain
        # type requirements come separately from the rule declaration.
        instance_schema = schema
        if kw.get("toolchains") != None and "toolchains" not in schema:
            values["_forge_variable_sources"] = kw.pop("toolchains")
            instance_schema = dict(schema, _forge_variable_sources = "label_list")
        if toolchain_owner != None:
            values["_forge_toolchain_owner"] = toolchain_owner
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
        for key, value in values.items():
            if type(value) == "struct" and hasattr(value, "_forge_scalar_select"):
                values[key] = select(value._forge_scalar_select, value.no_match_error)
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
        single_files = [k for k, spec in attrs.items() if len(spec) > 6 and spec[6] and values.get(k) != None]
        if single_files:
            values["_forge_single_files"] = single_files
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
            elif hasattr(kwargs["cfg"], "_none_transition"):
                values["_forge_unsupported"] = "config.none transition"
            elif hasattr(kwargs["cfg"], "_feature_flag_attribute"):
                values["_forge_unsupported"] = "feature flag transition via " + kwargs["cfg"]._feature_flag_attribute
            else:
                values["_forge_platform"] = kwargs["cfg"](_transition_attrs(values, schema))
        forge_record(kind, values, instance_schema, (origin, func))
    return register

def select(options, no_match_error = ""):
    options = {str(key): value for key, value in options.items()}
    scalar = all([type(v) in ("string", "Label") for v in options.values()])
    # A module-level select is configured by the rule that consumes it.
    if scalar and forge_loading_bzl() and any([k.startswith("@") for k in options]):
        return struct(_forge_scalar_select = options, no_match_error = no_match_error)
    keys = forge_select(options.keys(), scalar)
    if keys:
        if any([options[k] != options[keys[0]] for k in keys[1:]]):
            fail("ambiguous select: " + str(keys))
        return options[keys[0]]
    if "//conditions:default" in options:
        return options["//conditions:default"]
    return forge_unmatched_select(no_match_error or ("no host selection in " + str(options.keys())), options.keys())

def glob(include, exclude = [], exclude_directories = 1, allow_empty = True, **kwargs):
    result = forge_glob(include, exclude, False, not exclude_directories)
    if not result and not allow_empty:
        fail("glob matched no files: " + str(include))
    return result

def subpackages(include, exclude = [], allow_empty = False):
    result = forge_glob(include, exclude, True)
    if not result and not allow_empty:
        fail("no matching subpackages: " + str(include))
    return result

def Label(x):
    if type(x) == "Label":
        return x
    if x.startswith("@") and "//" not in x:
        # A repository shorthand denotes its same-named root target.
        # Expand before mapping the apparent repository to its canonical name.
        x = x + "//:" + x.lstrip("@")
    return forge_label_value(forge_label(x, True))

def package_relative_label(x):
    return x if type(x) == "Label" else forge_label_value(forge_label(x))

def _owner_package(pkg):
    if pkg.startswith("_forge_external/"):
        repo, _, local = pkg.removeprefix("_forge_external/").partition("/")
        return repo, local
    return "", pkg

def _output_root(path):
    base = "bazel-out/forge/bin"
    if not path.startswith(base + "/"):
        return ""
    if path.startswith(base + "/_forge_cfg/"):
        config = path.split("/")[4]
        if len(config) == 64 and not config.strip("0123456789abcdef"):
            return base + "/_forge_cfg/" + config
    return base

def _short_path(path):
    relative = path.removeprefix(_output_root(path) + "/")
    if relative.startswith("external/"):
        return "../" + relative.removeprefix("external/")
    if relative.startswith("_forge_external/"):
        return "../" + relative.removeprefix("_forge_external/")
    return relative

def file(p, owner, directory = False):
    repo, package = _owner_package(owner)
    short = _short_path(p)
    base = p.split("/")[-1]
    root = _output_root(p)
    return struct(
        _forge_file = True,
        root = struct(path = root),
        path = p,
        short_path = short,
        dirname = p.rpartition("/")[0],
        basename = base,
        extension = base.rpartition(".")[2] if "." in base else "",
        is_source = not p.startswith("bazel-out/forge/bin/"),
        is_directory = directory,
        owner = struct(package = package, workspace_name = repo, repo_name = repo, workspace_root = "external/" + repo if repo else ""),
    )

def path(x):
    return x.path if hasattr(x, "path") else str(x)

def make_args():
    items = []
    options = dict(format = "shell", pairs = {})
    def use_param_file(param_file_arg, use_always = False):
        options.update(pattern = param_file_arg, always = use_always)
        return result_args
    def set_param_file_format(format):
        if format not in ["multiline", "shell", "flag_per_line"]:
            fail("unsupported parameter file format " + format)
        options["format"] = format
        return result_args
    def add(arg_name_or_value, value = None, format = None):
        if value == None:
            value = arg_name_or_value
        else:
            options["pairs"][len(items)] = 1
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
            options["pairs"][len(items)] = len(words) if before_each == None else 0
            items.append(arg_name_or_values)
        for word in words:
            if before_each != None:
                options["pairs"][len(items)] = 1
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
            options["pairs"][len(items)] = 1
            items.append(arg_name_or_values)
        text = join_with.join(words)
        items.append(format_joined % text if format_joined != None else text)
        return result_args
    result_args = struct(options = options, use_param_file = use_param_file, set_param_file_format = set_param_file_format, items = items, add = add, add_all = add_all, add_joined = add_joined)
    return result_args

def _package_contains(groups, label):
    for group in groups:
        included = False
        for spec in group["packages"]:
            negative = spec.startswith("-")
            pattern = spec.removeprefix("-")
            match = pattern == "public"
            if group["repo"] == label.repo_name and pattern.startswith("//"):
                package = pattern[2:]
                if package.endswith("/..."):
                    parent = package[:-4]
                    match = label.package == parent or label.package.startswith(parent + "/")
                else:
                    match = package == "..." or package == label.package
            if match:
                included = not negative
                if negative:
                    break
        if included:
            return True
    return False

# File structs contain only immutable values. Keep different owners and
# directory artifacts separate even if their execution paths coincide.
def _input_file(cache, p, directory = False):
    owner = forge_file_owner(p)
    key = (p, owner, directory)
    result = cache.get(key)
    if result == None:
        result = file(p, owner, directory)
        cache[key] = result
    return result

def _edge_info(edge, providers, input_files):
    info = dict(providers.get(edge["key"], {}))
    # With stamping disabled the workspace contributes no build properties.
    if edge["key"] == "@bazel_tools//tools/build_defs/build_info:java_build_info":
        info[OutputGroupInfo] = OutputGroupInfo(redacted_build_info_files = depset())
    # The built-in group contains no packages. The C++ toolchain carries
    # this provider even for targets that never disable header checks.
    if edge["key"] == "@bazel_tools//tools/build_defs/cc/whitelists/parse_headers_and_layering_check:disabling_parse_headers_and_layering_check_allowed":
        info[PackageSpecificationInfo] = PackageSpecificationInfo(contains = lambda label: False)
    if edge.get("xcode_unavailable"):
        info[apple_common.XcodeVersionConfig] = apple_common.XcodeVersionConfig(
            xcode_version = lambda: None,
            minimum_os_for_platform_type = lambda platform_type: None,
            sdk_version_for_platform = lambda platform: None,
        )
    if OutputGroupInfo in info:
        info[OutputGroupInfo] = forge_groups(info[OutputGroupInfo]._forge_groups, OutputGroupInfo)
    if "package_specs" in edge:
        info[PackageSpecificationInfo] = PackageSpecificationInfo(contains = lambda label: _package_contains(edge["package_specs"], label))
    if "platform" in edge:
        info[platform_common.PlatformInfo] = platform_common.PlatformInfo(label = forge_label_value(edge["platform"]))
    if "constraint" in edge:
        info[platform_common.ConstraintValueInfo] = platform_common.ConstraintValueInfo(label = forge_label_value(edge["constraint"]))
    if DefaultInfo not in info:
        trees = edge.get("directories", [])
        target_files = [_input_file(input_files, p, p in trees) for p in edge["files"]]
        runtime = target_files + [_input_file(input_files, p, p in trees) for p in edge.get("runfiles", [])]
        runfiles = _runfiles(runtime)
        info[DefaultInfo] = DefaultInfo(files = depset(target_files), executable = target_files[0] if edge.get("source") and len(target_files) == 1 else None, default_runfiles = runfiles, data_runfiles = runfiles)
    return info

def _edge_target(label, info, actions = None, kind = ""):
    return forge_target(label, info, info[DefaultInfo].files if hasattr(info[DefaultInfo], "files") else depset(), info[DefaultInfo], actions, kind)

def _is_tool_configuration():
    return False

# Compute provider-only aspects in dependency order. Their providers are
# visible through the annotated edge, never in the base target's provider set.
def _matches_providers(info, requirements):
    if not requirements:
        return True
    alternatives = requirements if type(requirements[0]) == "list" else [requirements]
    return any([all([p in info for p in group]) for group in alternatives])

def _toolchain_providers(group, providers):
    selected = {}
    for key, binding in group.get("types", {}).items():
        if binding == None:
            selected[key] = None
            continue
        target = binding["provider_target"]
        info = providers.get(target, {}).get(platform_common.ToolchainInfo)
        if info == None:
            fail("missing ToolchainInfo from " + target)
        selected[key] = info
    for canonical, key in group.get("canonical_types", {}).items():
        selected[canonical] = selected[key]
    return selected | {forge_label_value(k): v for k, v in selected.items()}

def _merge_aspect_providers(info, extra, label):
    for key, value in extra.items():
        if key == OutputGroupInfo:
            groups = dict(info[key]._forge_groups) if key in info else {}
            for name, files in value._forge_groups.items():
                if name in groups:
                    fail("duplicate output group " + name + " on " + label)
                groups[name] = files if type(files) == "depset" else depset(files)
            value = forge_groups(groups, OutputGroupInfo)
        elif key in info:
            fail("duplicate aspect provider " + str(key) + " on " + label)
        info[key] = value

def apply_aspect(spec, nodes, providers, input_files, by_field, field, index, bindings, recorded, directory, variables, bzlmod_enabled, parameters, cache, imports, scope, consumer):
    previous = by_field.setdefault(field, [])
    if len(previous) == index:
        previous.append({})
    results = previous[index]
    for node in nodes:
        label = node["label"]
        cached = cache.get((scope, label))
        if cached != None:
            owner, outputs, provided = cached
            results[label] = provided
            if owner != consumer:
                imports.setdefault(owner, {}).update({path: True for path in outputs})
            continue
        base = _edge_info(dict(key = label, files = node["files"], directories = node["directories"] or []), providers, input_files)
        if not _matches_providers(base, spec.required):
            continue
        if spec.previous:
            for prior in previous[:index]:
                extra = prior.get(label, {})
                if _matches_providers(extra, spec.previous):
                    _merge_aspect_providers(base, extra, label)
        attrs = dict(node["attrs"])
        rule_files = {name: [] for name, kind in node["schema"].items() if kind in ["label", "label_list", "label_keyed_string_dict", "string_keyed_label_dict"]}
        if node["kind"] == "filegroup":
            rule_files["srcs"] = []
        for name, edges in node["edges"].items():
            targets = []
            for edge in edges:
                info = _edge_info(edge, providers, input_files)
                if name in node["propagate"]:
                    _merge_aspect_providers(info, results.get(edge["key"], {}), edge["key"])
                targets.append(_edge_target(edge["label"], info, kind = edge.get("kind", "")))
            rule_files[name] = [f for target in targets for f in target[DefaultInfo].files.to_list()]
            kind = node["schema"].get(name)
            if kind == "label_keyed_string_dict":
                attrs[name] = dict(zip(targets, attrs[name].values()))
            elif kind == "string_keyed_label_dict":
                attrs[name] = dict(zip(attrs[name].keys(), targets))
            elif kind == "label" or (kind == None and type(attrs.get(name)) == "string"):
                attrs[name] = targets[0] if targets else None
            else:
                attrs[name] = targets
        toolchains = {}
        for ty, key in node["tools"].items():
            info = _edge_info(dict(key = key, files = []), providers, input_files)
            _merge_aspect_providers(info, results.get(key, {}), key)
            toolchains[ty] = _edge_target(key, info)
        attrs["name"] = label.rsplit(":", 1)[1]
        rule = struct(kind = node["kind"], files = struct(**rule_files), attr = struct(**attrs), toolchains = forge_groups(dict(toolchains, toolchain_types = lambda: toolchains.keys()), None))
        actions = [
            struct(
                mnemonic = step["mnemonic"],
                outputs = depset([file(p, node["package"], p in (node["directories"] or [])) for p in step["outputs"]]),
            )
            for step in node["actions"]
        ]
        result = record_commands(
            spec.impl, parameters["schema"], parameters["values"], parameters["files"],
            directory + "/" + str(len(recorded)), node["package"],
            bindings, parameters["edges"], label, providers, input_files, dict(variables), {}, bzlmod_enabled, node["kind"], recorded, node["build_file"] or "",
            aspect_target = _edge_target(label, base, actions), aspect_rule = rule,
        )
        provided = {}
        for value in _provider_list(result):
            key = value._forge_provider
            if key in provided or (key in base and key != OutputGroupInfo):
                fail("duplicate aspect provider " + str(key) + " on " + label)
            provided[key] = value
        results[label] = provided
        # Retain action-producing aspects only. Metadata-only traversals may
        # visit the entire workspace and do not need shared output identity.
        steps, outputs, _ = recorded[-1]
        if steps:
            cache[(scope, label)] = (consumer, outputs.keys(), provided)
    return results

def _provider_list(result):
    if type(result) == "struct" or hasattr(result, "_forge_provider"):
        return [result]
    return result or []

def record_commands(impl, schema, values, inputs, directory, pkg, bindings, edges, label, providers, input_files, variables, aspects, bzlmod_enabled, rule_class, recorded, build_file_path, aspect_target = None, aspect_rule = None):
    files = {}
    single = {}
    executables = {}
    tool_providers = {}
    repo, package = _owner_package(pkg)
    visible_label = values.get("_forge_original_label", label)
    target = forge_label_value("@@" + repo + "//" + package + ":" + visible_label.rsplit(":", 1)[1] if repo else visible_label)
    attrs = {"name": target.name, "deprecation": values.get("deprecation", ""), "features": values.get("features", []), "tags": values.get("tags", []), "testonly": values.get("testonly", False)}
    outputs = {}
    declared = {}
    bin_dir = variables["BINDIR"]
    shared = {}
    def declare_output(name, sibling, tree, shareable = False):
        if any([part in ["", ".", ".."] for part in name.split("/")]):
            fail("invalid output name " + name)
        parent = "bazel-out/forge/bin" if shareable else directory
        if sibling != None:
            if sibling.owner.package != package or sibling.owner.workspace_name != repo:
                fail("sibling must belong to the same package")
            relative = sibling.path.removeprefix(_output_root(sibling.path) + "/").rpartition("/")[0]
            parent = bin_dir + ("/" + relative if relative else "")
        result = file((parent + "/" if parent else "") + name, pkg, tree)
        if shareable and result.path in shared:
            return declared[result.path]
        if result.path in declared:
            fail("duplicate declared output " + result.path)
        declared[result.path] = result
        return result
    def declare_file(name, sibling = None):
        return declare_output(name, sibling, False)
    def declare_shareable_artifact(name):
        out = declare_output(name, None, False, True)
        shared[out.path] = True
        return out
    def declare_directory(name, sibling = None):
        return declare_output(name, sibling, True)
    for k, kind in schema.items():
        if k.startswith("_forge_aspect_input_"):
            continue
        if kind in ["label", "label_list", "label_keyed_string_dict", "string_keyed_label_dict"]:
            files[k] = [_input_file(input_files, p) for p in inputs.get(k, [])]
            targets = []
            trees = {}
            for edge in edges.get(k, []):
                info = _edge_info(edge, providers, input_files)
                if k in getattr(impl, "plugin_flags", {}):
                    plugin = impl.plugin_flags[k]
                    info[plugin] = plugin(runtime_deps = [])
                for results in aspects.get(k, []):
                    _merge_aspect_providers(info, results.get(edge["key"], {}), edge["key"])
                targets.append(_edge_target(edge["label"], info, kind = edge.get("kind", "")))
                for f in info[DefaultInfo].files.to_list():
                    if f.is_directory:
                        trees[f.path] = f
            if trees:
                files[k] = [trees.get(f.path, f) for f in files[k]]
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
                provider = attrs[k][DefaultInfo].files_to_run if attrs[k] else None
                executables[k] = (provider.executable if provider else None) or single[k]
                if provider and provider.executable:
                    tool_providers[provider.executable.path] = provider
                if k in values.get("_forge_attr_transitions", {}):
                    # An attribute transition exposes a list even for a single configuration.
                    attrs[k] = targets
        elif kind == "output":
            attrs[k] = forge_label_value(str(target).rsplit(":", 1)[0] + ":" + values[k]) if values.get(k) != None else None
            outputs[k] = declare_file(values[k]) if values.get(k) != None else None
        elif kind == "output_list":
            attrs[k] = [forge_label_value(str(target).rsplit(":", 1)[0] + ":" + name) for name in values.get(k, [])]
            outputs[k] = [declare_file(name) for name in values.get(k, [])]
        else:
            attrs[k] = values.get(k, _empty_attr(kind))
    attrs["toolchains"] = attrs.pop("_forge_variable_sources", [])
    files["toolchains"] = files.pop("_forge_variable_sources", [])
    for source in attrs["toolchains"]:
        if platform_common.TemplateVariableInfo not in source:
            fail("expected TemplateVariableInfo from " + str(source.label))
        variables.update(source[platform_common.TemplateVariableInfo].variables)
    def expand_make_variables(attribute_name, command, additional_substitutions):
        env = dict(variables)
        env.update(additional_substitutions)
        def expand_short(part):
            if "$" not in part:
                return part
            chunks = part.split("$")
            result = chunks[0]
            for chunk in chunks[1:]:
                if chunk and chunk[0] in ["@", "<"] and chunk[0] in env:
                    result += env[chunk[0]] + chunk[1:]
                else:
                    result += "$" + chunk
            return result
        text = ""
        for part in command.split("$$"):
            pieces = part.split("$(")
            expanded = expand_short(pieces[0])
            for piece in pieces[1:]:
                name, close, rest = piece.partition(")")
                if not close or name not in env:
                    fail("unknown make variable in " + attribute_name + ": $(" + name + ")")
                expanded += env[name] + expand_short(rest)
            text += "$" + expanded
        return text[1:]
    def expand_location(input, targets = [], short_paths = False):
        # Label resolution has already happened on the dependency edges.
        locations = {}
        for entries in edges.values():
            for edge in entries:
                locations[edge["label"]] = edge["files"]
                locations[edge.get("spec", edge["key"])] = edge["files"]
        for out in predeclared:
            locations["//" + pkg + ":" + out.path.removeprefix(directory + "/")] = [out.path]
        parts = input.split("$(")
        text = parts[0]
        for part in parts[1:]:
            expression, close, rest = part.partition(")")
            mode, space, spec = expression.partition(" ")
            if mode not in ["location", "locations", "execpath", "execpaths", "rootpath", "rootpaths"] or not space or not close:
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
            if not mode.endswith("s") and len(paths) != 1:
                fail("location requires one file for " + spec)
            short = mode.startswith("rootpath") or (short_paths and mode.startswith("location"))
            text += " ".join([_short_path(p) if short else p for p in paths]) + rest
        return text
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
        if toolchain != None and str(toolchain) not in group["types"] and str(toolchain) not in group.get("canonical_types", {}):
            fail("toolchain " + str(toolchain) + " is not declared in execution group " + name)
        return dict(exec_group = name, execution_platform = group["execution_platform"])
    def collect_runfiles(files = [], transitive_files = None, collect_default = False, collect_data = False, symlinks = {}, root_symlinks = {}):
        if symlinks or root_symlinks:
            fail("runfiles symlinks are unsupported")
        transitive = [transitive_files] if transitive_files != None else []
        empty = []
        if collect_default or collect_data:
            for name in ["srcs", "deps", "data"]:
                for dep in attrs.get(name) or []:
                    info = dep[DefaultInfo]
                    if name == "data" or collect_data:
                        transitive.append(info.data_runfiles.files)
                        empty.append(info.data_runfiles.empty_filenames)
                    # A raw source in srcs/deps is a build input. Collecting
                    # it alongside the executable can shadow its runfile path.
                    if name != "data" and collect_default and dep._forge_kind != "source":
                        transitive.append(info.default_runfiles.files)
                        empty.append(info.default_runfiles.empty_filenames)
        return _runfiles(files, depset(transitive = transitive), depset(transitive = empty))
    predeclared = list(declared.values())
    commands = []
    def flatten(arguments, outputs):
        argv = []
        params = []
        for i, arg in enumerate(arguments):
            if not hasattr(arg, "items"):
                argv.append(path(arg))
                continue
            opts = getattr(arg, "options", {})
            if "pattern" not in opts or (not opts["always"] and len(" ".join(arg.items)) < 16384):
                argv.extend(arg.items)
                continue
            words = arg.items
            if opts["format"] == "flag_per_line":
                flags = []
                end = 0
                for pos, word in enumerate(words):
                    if pos < end:
                        continue
                    count = opts["pairs"].get(pos, 0)
                    end = pos + 1 + count
                    if word.startswith("--"):
                        flags.append(word + ("=" + " ".join(words[pos + 1:end]) if count else ""))
                    else:
                        argv.extend(words[pos:end])
                words = flags
            param = declare_file(outputs[0].basename + ".params-" + str(i), sibling = outputs[0])
            if opts["format"] == "shell":
                words = [forge_shell_quote(w) for w in words]
            commands.append(dict(mnemonic = "Write", text = "".join([w + "\n" for w in words]), executable = False, outputs = [param.path]))
            params.append(param.path)
            argv.append(opts["pattern"] % param.path)
        return argv, params
    def tool_path(tool):
        return path(getattr(tool, "executable", tool))
    def action_inputs(inputs, tools, params):
        paths = {path(item): True for item in _as_list(inputs)}
        trees = {}
        empty = {}
        for tool in tools:
            # A mixed tools list can contain a depset of toolchain files
            # alongside executable FilesToRunProviders.
            if type(tool) == "depset":
                for item in tool.to_list():
                    paths[item.path] = True
                continue
            exe = tool_path(tool)
            paths[exe] = True
            provider = tool if hasattr(tool, "_runtime") else tool_providers.get(exe)
            # FilesToRun includes companion outputs alongside the executable.
            # Only explicit runfiles belong inside its runfiles tree.
            if provider and getattr(provider, "_tool_files", None):
                for f in _as_list(provider._tool_files):
                    paths[f.path] = True
            runtime = getattr(provider, "_runtime", None)
            if runtime:
                files = [f.path for f in runtime.files.to_list()]
                if files and files != [exe]:
                    trees[exe] = files
                    if runtime.empty_filenames:
                        empty[exe] = runtime.empty_filenames.to_list()
                    for p in files:
                        paths[p] = True
        result = dict(inputs = params + paths.keys())
        if empty:
            result["tool_empty_runfiles"] = empty
        if trees:
            result["tool_runfiles"] = trees
        return result
    def run(executable, arguments = [], outputs = [], mnemonic = "Run", env = {}, inputs = [], tools = [], **kwargs):
        # Optional output groups can register tools unavailable on this platform.
        # Keep their dependency edges and diagnose only a selected action.
        argv, params = flatten(arguments, outputs)
        program = [] if executable == None else [executable]
        recorded = action_inputs(inputs, program + list(_as_list(tools)), params)
        recorded.update(execution(kwargs))
        if not program:
            recorded["missing_executable"] = True
        commands.append(dict(mnemonic = mnemonic, argv = [tool_path(t) for t in program] + argv, env = env, outputs = [path(p) for p in outputs], **recorded))
    def run_shell(command, outputs, env = {}, mnemonic = "RunShell", arguments = [], inputs = [], tools = [], **kwargs):
        argv, params = flatten(arguments, outputs)
        recorded = action_inputs(inputs, _as_list(tools), params)
        recorded.update(execution(kwargs))
        commands.append(dict(mnemonic = mnemonic, shell = command, arguments = argv, env = env, outputs = [path(p) for p in outputs], **recorded))
    def write(output, content, is_executable = False, execution_requirements = {}):
        text = "\n".join(content.items) + "\n" if hasattr(content, "items") else content
        commands.append(dict(mnemonic = "Write", text = text, executable = is_executable, outputs = [path(output)], execution_requirements = execution_requirements))
    def template_dict():
        entries = {}
        def add(key, value):
            entries[key] = value
            return result
        def add_joined(key, values, *, join_with, map_each, format_joined = None, uniquify = False, allow_closure = False):
            args = make_args()
            args.add_joined(values, join_with = join_with, map_each = map_each, format_joined = format_joined, uniquify = uniquify, omit_if_empty = False)
            return add(key, args.items[0])
        result = struct(entries = entries, add = add, add_joined = add_joined)
        return result
    def expand_template(template, output, substitutions = {}, is_executable = False, computed_substitutions = None):
        substitutions = dict(substitutions)
        if computed_substitutions != None:
            substitutions.update(computed_substitutions.entries)
        commands.append(dict(mnemonic = "TemplateExpand", template = template.path, inputs = [template.path], substitutions = substitutions, executable = is_executable, outputs = [output.path]))
    symlinks = {}
    shared_links = {}
    def declare_symlink(filename, sibling = None):
        out = declare_file(filename, sibling)
        symlinks[out.path] = True
        return out
    def symlink(output, target_file = None, target_path = None, is_executable = False, progress_message = None, use_exec_root_for_source = False, **kwargs):
        if output.path in symlinks:
            if target_file != None or not target_path or target_path.startswith("/") or is_executable or kwargs:
                fail("expected a relative runfile symlink")
            commands.append(dict(mnemonic = "Symlink", relative_link = target_path, outputs = [output.path]))
            return
        if target_file == None or target_path != None or kwargs:
            fail("symlink requires a declared target_file")
        command = dict(mnemonic = "Symlink", link = target_file.path, executable = is_executable, inputs = [target_file.path], outputs = [output.path])
        if output.path in shared:
            if output.path in shared_links:
                if shared_links[output.path] != command:
                    fail("conflicting symlinks for " + output.path)
                return
            shared_links[output.path] = command
        commands.append(command)
    actions = struct(_forge_toolchain_types = bindings.get("types", {}).keys(), declare_shareable_artifact = declare_shareable_artifact, declare_directory = declare_directory, declare_symlink = declare_symlink, template_dict = template_dict, run = run, run_shell = run_shell, write = write, args = make_args, declare_file = declare_file, expand_template = expand_template, symlink = symlink)
    ctx = struct(
        label = target,
        build_file_path = build_file_path,
        workspace_name = "_main",
        _bzlmod_enabled = bzlmod_enabled,
        _forge_rule_class = rule_class,
        package_relative_label = package_relative_label,
        expand_make_variables = expand_make_variables,
        version_file = file("bazel-out/volatile-status.txt", ""),
        info_file = file("bazel-out/stable-status.txt", ""),
        configuration = struct(host_path_separator = ":", default_shell_env = {}, has_separate_genfiles_directory = lambda: False, coverage_enabled = False, is_tool_configuration = _is_tool_configuration, runfiles_enabled = lambda: True, is_sibling_repository_layout = lambda: False, stamp_binaries = lambda: False),
        fragments = struct(java = _java_fragment(), cpp = _cpp_fragment(variables["COMPILATION_MODE"]), proto = struct(experimental_protoc_opts = [])),
        tokenize = forge_tokenize,
        coverage_instrumented = lambda target = None: False,
        features = [f for f in attrs["features"] if not f.startswith("-")],
        disabled_features = [f[1:] for f in attrs["features"] if f.startswith("-")],
        target_platform_has_constraint = lambda value: str(value.label) in bindings.get("target_constraints", []),
        build_setting_value = values.get("build_setting_default"),
        var = variables,
        bin_dir = struct(path = bin_dir),
        genfiles_dir = struct(path = bin_dir),
        toolchains = _toolchain_providers(bindings, providers),
        exec_groups = {name: struct(toolchains = _toolchain_providers(group, providers)) for name, group in groups.items()},
        actions = actions,
        runfiles = collect_runfiles,
        expand_location = expand_location,
        files = struct(**files),
        file = struct(**single),
        executable = struct(**executables),
        attr = struct(**attrs),
        outputs = struct(**outputs),
    )
    if aspect_target != None:
        ctx = struct(rule = aspect_rule, **{key: getattr(ctx, key) for key in dir(ctx)})
    forge_set_subrule_context(ctx)
    impl = getattr(impl, "impl", impl)
    result = impl(aspect_target, ctx) if aspect_target != None else impl(ctx)
    forge_set_subrule_context(None)
    if aspect_target != None:
        recorded.append((commands, declared, shared))
        return result
    if recorded:
        pending = []
        for steps, outputs_by_path, shareable in recorded:
            for aspect_path, output in outputs_by_path.items():
                if aspect_path in declared:
                    fail("duplicate aspect output " + aspect_path)
                declared[aspect_path] = output
            shared.update(shareable)
            pending.extend(steps)
        commands = pending + commands
    provided = {}
    for value in _provider_list(result):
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
    provided[DefaultInfo] = DefaultInfo(files = depset(defaults), executable = executable, default_runfiles = runtime or _runfiles(), data_runfiles = getattr(default, "data_runfiles", None) or getattr(default, "runfiles", None) or _runfiles())
    providers[label] = provided
    return dict(
        commands = commands,
        groups = group_files,
        declared = declared.keys(),
        shared = shared.keys(),
        directories = [f.path for f in declared.values() if f.is_directory],
        predeclared = [f.path for f in predeclared],
        defaults = [f.path for f in defaults],
        executable = executable.path if executable != None else None,
        runfiles = [f.path for f in runtime.files.to_list()] if runtime != None else None,
        empty_runfiles = runtime.empty_filenames.to_list() if runtime != None else [],
    )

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

# rules_android re-exports this namespace when loading the AAR import rule.
def _create_dex_merger_actions(*args, **kwargs):
    fail("Android DEX actions are unsupported")

android_common = struct(create_dex_merger_actions = _create_dex_merger_actions)

proto_common_do_not_use = struct(INCOMPATIBLE_ENABLE_PROTO_TOOLCHAIN_RESOLUTION = True)

def setting_value(impl, value, attrs, inputs, schema, key):
    owner, package = _owner_package(key.removeprefix("//").rsplit(":", 1)[0])
    target = forge_label_value("@@" + owner + "//" + package + ":" + key.rsplit(":", 1)[1] if owner else key)
    defaults = {"string": "", "bool": False, "int": 0, "string_list": [], "int_list": [], "label_list": [], "string_dict": {}, "string_list_dict": {}}
    fields = {k: attrs.get(k, defaults.get(kind)) for k, kind in schema.items()}
    fields["name"] = target.name
    for name, flag in inputs.items():
        fields[name] = {config_common.FeatureFlagInfo: config_common.FeatureFlagInfo(value = flag)}
    result = impl(struct(build_setting_value = value, attr = struct(**fields), label = target))
    for info in _provider_list(result):
        if getattr(info, "_forge_provider", None) == config_common.FeatureFlagInfo:
            return info.value
    return value
