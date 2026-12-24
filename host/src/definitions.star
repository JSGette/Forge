# Definitions shared by BUILD files and module extensions.
def forge_set_methods(value):
    if type(value) != "set":
        return value
    def replace(items):
        value.clear()
        value.update(items)
    return struct(
        difference_update = lambda other: replace(value.difference(other)),
        intersection_update = lambda other: replace(value.intersection(other)),
        symmetric_difference_update = lambda other: replace(value.symmetric_difference(other)),
    )

def DefaultInfo(**fields):
    if "files_to_run" not in fields:
        fields["files_to_run"] = struct(executable = fields.get("executable"), _tool_files = fields.get("files"), _runtime = fields.get("default_runfiles") or fields.get("runfiles"), runfiles_manifest = None, repo_mapping_manifest = None)
    return struct(_forge_provider = DefaultInfo, **fields)

def provider(doc = None, fields = None, init = None, **kwargs):
    factory = []
    def make(**values):
        if fields != None:
            for field in values:
                if field not in fields:
                    fail("undeclared provider field " + field)
        return struct(_forge_provider = factory[0], **values)
    if init == None:
        factory.append(make)
        return make
    def construct(*args, **kwargs):
        return make(**init(*args, **kwargs))
    factory.append(construct)
    return construct, make

PackageSpecificationInfo = provider()

def RunEnvironmentInfo(environment = {}, inherited_environment = []):
    return struct(_forge_provider = RunEnvironmentInfo, environment = environment, inherited_environment = inherited_environment)

def subrule(implementation, attrs = {}, **kwargs):
    def invoke(*args, **kw):
        if kw.get("_forge_declaration"):
            return attrs
        ctx = forge_subrule_context()
        for name in attrs:
            if name in kw:
                fail("cannot override subrule dependency " + name)
            kw[name] = getattr(ctx.attr, "_forge_sr" + name)
        return implementation(ctx, *args, **kw)
    return invoke

def macro(implementation, attrs = {}, inherit_attrs = None, **kwargs):
    empty = {"string": "", "bool": False, "int": 0, "string_list": [], "label_list": []}
    inherited = {}
    if inherit_attrs != None:
        inherited["tags"] = ("string_list", None, False)
        if inherit_attrs != "common":
            inherited.update(inherit_attrs(_forge_inherit_attrs = True))
    specs = {k: v for k, v in inherited.items() if k not in attrs}
    specs.update({k: v for k, v in attrs.items() if v != None})
    def call(name = None, visibility = None, **kw):
        if kw.get("_forge_inherit_attrs"):
            return {k: spec for k, spec in specs.items() if not k.startswith("_")}
        if name == None:
            fail("macro requires name")
        values = {}
        for k, v in specs.items():
            if v[2] and kw.get(k) == None:
                fail("missing mandatory attribute " + k + " for " + name)
            values[k] = (v[1] if v[1] != None else empty.get(v[0])) if k in attrs else None
        for k in kw:
            if k in attrs and attrs[k] == None:
                fail("removed macro attribute " + k)
        values.update(kw)
        for key, spec in specs.items():
            value = values.get(key)
            if value == None:
                continue
            if spec[0] == "label":
                values[key] = package_relative_label(value)
            elif spec[0] == "label_list":
                values[key] = [package_relative_label(v) for v in value]
            elif spec[0] == "label_keyed_string_dict":
                values[key] = {package_relative_label(k): v for k, v in value.items()}
            elif spec[0] == "string_keyed_label_dict":
                values[key] = {k: package_relative_label(v) for k, v in value.items()}
        implementation(name = name, visibility = visibility, **values)
    return call

def depset(direct = [], order = "default", transitive = []):
    if order not in ["default", "preorder", "postorder", "topological"]:
        fail("unknown depset order " + order)
    children = []
    if direct == None:
        direct = []
    if transitive == None:
        transitive = []
    for dep in transitive:
        if order != "default" and dep.order not in ["default", order]:
            fail("incompatible depset orders")
        children.append(dep.to_list())
    values = []
    seen = {}
    unhashable = []
    if order == "topological":
        groups = [reversed(group) for group in reversed(children)] + [reversed(direct)]
    elif order == "preorder":
        groups = [direct] + children
    else:
        groups = children + [direct]
    for group in groups:
        for value in group:
            key = value.path if hasattr(value, "path") else value
            if type(key) == "struct" and not forge_hashable(key):
                if key not in unhashable:
                    unhashable.append(key)
                    values.append(value)
            elif key not in seen:
                seen[key] = True
                values.append(value)
    if order == "topological":
        values = list(reversed(values))
    def to_list():
        return list(values)
    return forge_depset(order, to_list, bool(values))

# rules_python uses a full regular expression match for importable names.
def _is_singleton_depset(files):
    return len(files.to_list()) == 1

def _label_runfiles_path(label):
    if not label.repo_name:
        return label.package
    return "../" + label.repo_name + ("/" + label.package if label.package else "")

def _is_shared_library(file):
    return file.extension in ["so", "dll", "dylib", "pyd", "wasm", "xll"] or forge_regex_match(file.basename, r".+[.](so|dylib)([.][0-9][a-zA-Z0-9_]*)+")

def _repo_mapping_manifest(ctx, runfiles, output):
    repos = {file.owner.repo_name: True for file in runfiles.files.to_list()}
    ctx.actions.write(output, forge_repo_manifest(repos.keys()))

def _runfiles(files = [], transitive_files = None, empty = depset()):
    contents = depset(files, transitive = [transitive_files] if transitive_files != None else [])
    def merge(other):
        return _runfiles(transitive_files = depset(transitive = [contents, other.files]), empty = depset(transitive = [empty, other.empty_filenames]))
    def merge_all(others):
        return _runfiles(transitive_files = depset(transitive = [contents] + [item.files for item in others]), empty = depset(transitive = [empty] + [item.empty_filenames for item in others]))
    return struct(_forge_runfiles = True, files = contents, merge = merge, merge_all = merge_all, symlinks = depset(), root_symlinks = depset(), empty_filenames = empty)

def _python_runfiles(ctx, runfiles):
    paths = {f.short_path: True for f in runfiles.files.to_list()}
    empty = {}
    for path in paths:
        if path.rpartition(".")[2] not in ("py", "pyc", "so", "pyd"):
            continue
        parts = path.split("/")
        start = 3 if path.startswith("../") else 1
        for i in range(start, len(parts)):
            if parts[i - 1] == "__pycache__":
                continue
            init = "/".join(parts[:i]) + "/__init__.py"
            if init not in paths and init + "c" not in paths:
                empty[init] = True
    return _runfiles(transitive_files = runfiles.files, empty = depset(empty.keys(), transitive = [runfiles.empty_filenames]))

py_internal = struct(
    merge_runfiles_with_generated_inits_empty_files_supplier = _python_runfiles,
    get_legacy_external_runfiles = lambda ctx: False,
    make_runfiles_respect_legacy_external_runfiles = lambda ctx, runfiles: runfiles,
    stamp_binaries = lambda ctx: ctx.configuration.stamp_binaries(),
    is_bzlmod_enabled = lambda ctx: ctx._bzlmod_enabled,
    create_repo_mapping_manifest = _repo_mapping_manifest,
    cc_helper = struct(is_valid_shared_library_artifact = _is_shared_library),
    regex_match = forge_regex_match,
    is_singleton_depset = _is_singleton_depset,
    get_label_repo_runfiles_path = _label_runfiles_path,
    is_tool_configuration = lambda ctx: ctx.configuration.is_tool_configuration(),
    runfiles_enabled = lambda ctx: ctx.configuration.runfiles_enabled(),
)

def _template_variables(variables):
    return {"variables": variables}

_TemplateVariableInfo, _raw_template_variables = provider(fields = ["variables"], init = _template_variables)
platform_common = struct(PlatformInfo = provider(fields = ["label"]), ConstraintValueInfo = provider(fields = ["label"]), ToolchainInfo = provider(), TemplateVariableInfo = _TemplateVariableInfo)

def _setting(kind):
    def declare(flag = False, **kwargs):
        return struct(kind = kind, flag = flag)
    return declare

def exec_group(toolchains = [], exec_compatible_with = []):
    return struct(toolchains = toolchains, exec_compatible_with = exec_compatible_with)

def _target():
    return None

def _none():
    return struct(_none_transition = True)

def _exec(exec_group = None):
    return struct(exec_group = exec_group)

def configuration_field(fragment, name):
    if (fragment, name) == ("coverage", "output_generator"):
        # Non-instrumented builds have no LCOV merger.
        return None
    if fragment == "java" and name in ["java_toolchain_bytecode_optimizer", "local_java_optimization_configuration"]:
        return None
    if fragment == "cpp":
        if name == "zipper":
            return Label("@bazel_tools//tools/zip:zipper")
        if name in ["custom_malloc", "libc_top", "cs_fdo_profile", "fdo_optimize", "fdo_prefetch_hints", "fdo_profile", "memprof_profile", "propeller_optimize", "proto_profile_path", "xbinary_fdo"]:
            return None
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
config = struct(exec = _exec, target = _target, none = _none, **{k: _setting(k) for k in ["int", "bool", "string", "string_list"]})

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

def _merge_header_info(header_info, deps, merged_deps):
    # Re-exported headers are direct headers of the merged context. Ordinary
    # dependency headers remain available through the transitive context.
    def merge(name):
        return depset(getattr(header_info, name) + [f for dep in merged_deps for f in getattr(dep, name)]).to_list()
    return struct(
        deps = list(deps),
        header_module = header_info.header_module,
        pic_header_module = header_info.pic_header_module,
        modular_public_headers = merge("modular_public_headers"),
        modular_private_headers = merge("modular_private_headers"),
        textual_headers = merge("textual_headers"),
        separate_module_headers = merge("separate_module_headers"),
        separate_module = header_info.separate_module,
        separate_pic_module = header_info.separate_pic_module,
    )

def _cc_snapshot(value):
    if value == None:
        return None
    # Module evaluation freezes these copies with the rest of the module.
    return dict(value) if type(value) == "dict" else list(value)

def _cc_internal():
    return struct(
        exec_os = lambda ctx: forge_exec_os(),
        check_private_api = forge_check_private_api,
        create_header_info = _create_header_info,
        create_header_info_with_deps = _merge_header_info,
        freeze = _cc_snapshot,
        cc_toolchain_features = _cc_features,
        actions2ctx_cheat = lambda actions: forge_subrule_context(),
        rule_class = lambda ctx: ctx._forge_rule_class,
        combine_cc_toolchain_variables = _combine_variables,
        intern_seq = lambda seq: list(seq),
        intern_string_sequence_variable_value = lambda seq: seq,
        is_tree_artifact = lambda file: file.is_directory,
        maybe_hash_preserve_extension = forge_short_filename,
        per_file_copts = lambda cpp_configuration, source_file, label: [],
        get_artifact_name_for_category = _cc_artifact_name,
        get_artifact_name_extension_for_category = lambda cc_toolchain, category: _cc_pattern(cc_toolchain, category)[1],
        declare_compile_output_file = _cc_output_file,
        create_cc_compile_action = _cc_compile,
        wrap_link_actions = _cc_link_actions,
        get_link_args = _cc_link_args,
        declare_other_output_file = lambda ctx, output_name, object_file: ctx.actions.declare_file(output_name, sibling = object_file),
        cc_toolchain_variables = lambda vars: dict(vars),
    )

cc_common = struct(
    check_experimental_cc_shared_library = lambda: True,
    internal_DO_NOT_USE = _cc_internal,
    get_memory_inefficient_command_line = lambda feature_configuration, action_name, variables: feature_configuration.command_line(action_name, variables),
    get_environment_variables = lambda feature_configuration, action_name, variables: feature_configuration.environment(action_name, variables),
    action_is_enabled = lambda feature_configuration, action_name: feature_configuration.action_enabled(action_name),
    get_tool_for_action = lambda feature_configuration, action_name: feature_configuration.tool_path(action_name),
    get_execution_requirements = lambda feature_configuration, action_name: feature_configuration.requirements(action_name),
)

InstrumentedFilesInfo = provider(fields = ["instrumented_files", "metadata_files"])

def _instrumented_files_info(ctx, source_attributes = [], dependency_attributes = [], extensions = None, metadata_files = [], coverage_support_files = None, coverage_environment = {}, reported_to_actual_sources = None):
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
        metadata_files = depset(metadata_files.to_list() if type(metadata_files) == "depset" else metadata_files, transitive = metadata),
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
    XcodeVersionConfig = provider(),
    apple_toolchain = _apple_toolchain,
    platform = _apple_platforms(),
    platform_type = struct(**{os: os for os in ["ios", "macos", "watchos", "tvos", "visionos"]}),
)

# rules_java checks for Google's legacy API while exporting java_common.
def _google_legacy_api_enabled():
    return False

def _expand_java_opts(ctx, name, tokenize, exec_paths = False):
    result = []
    data = getattr(ctx.attr, "data", [])
    for value in getattr(ctx.attr, name):
        value = ctx.expand_location(value, targets = data, short_paths = not exec_paths)
        value = ctx.expand_make_variables(name, value, {})
        if tokenize:
            result.extend(ctx.tokenize(value))
        else:
            result.append(value)
    return result

def _check_java_providers(items, name, expected):
    for item in items:
        if getattr(item, "_forge_provider", None) != expected:
            fail("unexpected provider in " + name)

def _java_compile(ctx, toolchain, output, manifest, plugins, classpath, direct, bootclasspath,
                  jvm_flags, compile_deps, javac_opts, strict_deps, label, deps_proto,
                  generated_classes, generated_sources, headers, sources, source_jars,
                  resources, resource_jars, classpath_resources, sourcepath, injecting_kind,
                  enable_jspecify, direct_classpath, processor_inputs, processor_outputs):
    builder = toolchain._javabuilder
    runtime = toolchain.java_runtime
    if not builder or not runtime:
        fail("Java compilation requires a JavaBuilder and a runtime")
    if resources or resource_jars.to_list() or classpath_resources:
        fail("Java compilation with embedded resources is unsupported")
    if generated_classes or generated_sources or processor_inputs or processor_outputs or plugins.plugins.processor_classes.to_list():
        fail("Java annotation processing is unsupported")
    jar = builder.tool.executable
    if jar.extension != "jar":
        fail("expected a JavaBuilder deploy jar")
    args = ctx.actions.args()
    args.add_all(toolchain.jvm_opt)
    args.add_all(builder.jvm_opts)
    args.add_all(jvm_flags)
    args.add("-jar", jar)
    args.add("--output", output)
    args.add("--output_manifest_proto", manifest)
    args.add("--native_header_output", headers)
    outputs = [output, manifest, headers]
    if deps_proto:
        args.add("--output_deps_proto", deps_proto)
        outputs.append(deps_proto)
    args.add("--target_label", str(label))
    if injecting_kind:
        args.add("--injecting_rule_kind", injecting_kind)
    args.add("--strict_java_deps", strict_deps)
    args.add_all("--direct_dependencies", direct)
    args.add_all("--classpath", classpath)
    args.add_all("--sources", sources)
    args.add_all("--source_jars", source_jars)
    args.add_all("--sourcepath", sourcepath)
    boot = bootclasspath.bootclasspath if bootclasspath else toolchain.bootclasspath
    args.add_all("--bootclasspath", boot)
    args.add_all("--deps_artifacts", compile_deps)
    args.add("--javacopts")
    for group in javac_opts.to_list():
        args.add_all(ctx.tokenize(group))
    args.add("--")
    ctx.actions.run(
        mnemonic = "Javac",
        executable = runtime.java_executable_exec_path,
        arguments = [args],
        inputs = depset(source_jars + sourcepath, transitive = [sources, classpath, direct, boot, compile_deps]),
        tools = [runtime.files, builder.tool, builder.data],
        outputs = outputs,
    )

def _java_archive_classpath(jars, excluded):
    skip = {item.path: True for item in excluded.to_list()}
    return depset([item for item in jars.to_list() if item.path not in skip], order = "preorder")

def _java_native_dirs(libraries):
    dirs = {}
    for library in libraries.to_list():
        if library.dynamic_library:
            dirs[library.dynamic_library.dirname] = True
    return dirs.keys()

def _check_java_toolchain(actions):
    if "@bazel_tools//tools/jdk:toolchain_type" not in actions._forge_toolchain_types:
        fail("Java actions require a declared Java toolchain")

def _java_internal():
    return struct(
        google_legacy_api_enabled = _google_legacy_api_enabled,
        create_compilation_action = _java_compile,
        target_kind = lambda target: target._forge_kind,
        check_java_toolchain_is_declared_on_rule = _check_java_toolchain,
        collect_native_deps_dirs = _java_native_dirs,
        get_runtime_classpath_for_archive = _java_archive_classpath,
        expand_java_opts = _expand_java_opts,
        check_provider_instances = _check_java_providers,
        incompatible_java_info_merge_runtime_module_flags = lambda: True,
    )

def _java_fragment():
    return struct(
        default_javac_flags_depset = depset(),
        default_jvm_opts = [],
        generate_java_deps = lambda: False,
        reduce_java_classpath = lambda: "OFF",
        use_header_compilation = lambda: False,
        use_header_compilation_direct_deps = lambda: False,
        use_ijars = lambda: True,
        strict_java_deps = "ERROR",
        enforce_explicit_java_test_deps = lambda: True,
        one_version_enforcement_level = "OFF",
        one_version_enforcement_on_java_tests = False,
        run_android_lint = False,
        multi_release_deploy_jars = False,
    )

java_common = struct(internal_DO_NOT_USE = _java_internal)

def OutputGroupInfo(**fields):
    return struct(_forge_provider = OutputGroupInfo, _forge_groups = fields, **fields)

AnalysisFailureInfo = provider(fields = ["causes"])
AnalysisTestResultInfo = provider(fields = ["success", "message"])

testing = struct(ExecutionInfo = provider(fields = ["requirements", "exec_group"]))
