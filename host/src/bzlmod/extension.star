def _file_ops(files):
    forge_stage_files(files)
    work = forge_workdir()
    def local(value):
        return "" if str(value) == work else str(value).removeprefix(work + "/").removeprefix("./")
    def path(value):
        name = local(value)
        if name in ("", "."):
            return forge_repo_path(work, True)
        location = name if name in files else json.decode(forge_repo("exists", dict(path = name)))
        if not name.startswith(("/", "@")):
            return forge_repo_path(work + "/" + name, bool(location))
        return forge_repo_path(location or name, bool(location))
    def watch(value):
        if local(value) not in files:
            forge_repo("watch", dict(path = str(value)))
    def execute(arguments, environment = {}, quiet = True, working_directory = "", timeout = 600):
        argv = []
        for arg in arguments:
            if type(arg) == "Label":
                arg = path(arg)
                watch(arg)
            argv.append(arg)
        result = json.decode(forge_repo("execute", dict(files = files, arguments = argv, environment = environment, cwd = working_directory, timeout = timeout)))
        files.clear()
        files.update(result["files"])
        return struct(return_code = result["return_code"], stdout = result["stdout"], stderr = result["stderr"])
    def read(path, **kwargs):
        name = local(path)
        selected = {name: files[name]} if name in files else {}
        return json.decode(forge_repo("read", dict(path = name, files = selected)))
    def create(path, content = "", executable = True, legacy_utf8 = True, **kwargs):
        files[local(path)] = dict(content = content, executable = executable, legacy_utf8 = legacy_utf8)
    return struct(local = local, path = path, watch = watch, execute = execute, read = read, create = create)

# Repository implementations are evaluated in Starlark. File publication and
# archive verification stay in Rust and happen after evaluation succeeds.
Label = forge_extension_label
package_relative_label = forge_extension_label

# A shared .bzl may export both repository rules and BUILD rules.
def visibility(value):
    pass

def select(options, no_match_error = ""):
    fail("select requires a BUILD configuration")

def transition(implementation, inputs, outputs):
    def apply(*args, **kwargs):
        fail("transitions require a BUILD configuration")
    return apply

def aspect(implementation, **kwargs):
    def apply(*args, **kwargs):
        fail("aspects require a BUILD configuration")
    return apply

def rule(implementation, **kwargs):
    def instantiate(**attrs):
        fail("BUILD rules cannot be instantiated during module resolution")
    return instantiate

def repository_rule(implementation, attrs = {}, **kwargs):
    def instantiate(name, canonical, options):
        options = {k: v for k, v in options.items() if v != None}
        values = {k: spec.default for k, spec in attrs.items()}
        for key in options:
            if key not in attrs:
                fail("unknown repository attribute " + key)
        for k, spec in attrs.items():
            if spec.mandatory and k not in options:
                fail("missing repository attribute " + k)
        values.update(options)
        for key in options:
            if attrs[key].label_keys:
                values[key] = {forge_tag_label(str(k)): v for k, v in options[key].items()}
        values["name"] = canonical
        files = {}
        ops = _file_ops(files)
        create, read, execute, path, watch = ops.create, ops.read, ops.execute, ops.path, ops.watch
        def checkout(directory):
            if values.get("branch") or values.get("tag"):
                fail("git_repo requires a pinned commit, not a branch or tag")
            spec = dict(
                path = ops.local(directory),
                remote = values["remote"],
                commit = values["commit"],
                submodules = values.get("init_submodules", False) or values.get("recursive_init_submodules", False),
            )
            files.update(json.decode(forge_repo("git", spec)))
            return struct(commit = values["commit"])
        def extract_archive(archive, rename_files = {}, output = "", stripPrefix = "", strip_prefix = "", type = ""):
            if stripPrefix and strip_prefix:
                fail("conflicting strip prefixes")
            name = ops.local(archive)
            files.update(json.decode(forge_repo("extract_archive", dict(path = name, type = type, archive = files.get(name), rename_files = rename_files, output = ops.local(output), strip_prefix = strip_prefix or stripPrefix))))
        def delete(path):
            name = ops.local(path)
            removed = files.pop(name, None) != None
            if not removed and name:
                children = [key for key in files if key.startswith(name + "/")]
                for key in children:
                    files.pop(key)
                removed = bool(children)
            return removed
        def template(path, template, substitutions = {}, executable = True, **kwargs):
            content = read(template)
            for k, v in substitutions.items():
                content = content.replace(k, v)
            create(path, content, executable)
        def urls(url):
            return [url] if type(url) == "string" else url
        def download(url, output, sha256 = "", executable = False, auth = {}, integrity = "", headers = {}):
            if headers:
                fail("custom download headers are unsupported")
            if auth:
                fail("authenticated repository downloads are unsupported")
            if not sha256 and not integrity and not executable and str(output).endswith(".json"):
                meta = json.decode(forge_repo("metadata_download", dict(path = ops.local(output), urls = urls(url), sha256 = "", allow_fail = False)))
                json.decode(meta["content"])
                create(output, meta["content"], executable = False)
                return struct(success = True, sha256 = meta["sha256"])
            data = json.decode(forge_repo("download", dict(urls = urls(url), sha256 = sha256, integrity = integrity, executable = executable)))
            files[ops.local(output)] = data
            return struct(success = True, sha256 = data["sha256"])
        def extract(url, output = "", sha256 = "", stripPrefix = "", strip_prefix = "", type = "", integrity = "", canonical_id = "", auth = {}, headers = {}):
            if headers:
                fail("custom download headers are unsupported")
            if auth:
                fail("authenticated repository downloads are unsupported")
            files.update(json.decode(forge_repo("extract", dict(urls = urls(url), path = ops.local(output), sha256 = sha256, strip_prefix = strip_prefix or stripPrefix, type = type, integrity = integrity, canonical_id = canonical_id))))
            return struct(success = True, sha256 = sha256)
        def apply_patch(patch_file, strip = 0):
            result = json.decode(forge_repo("patch", dict(files = files, patch = read(patch_file), strip = strip)))
            files.clear()
            files.update(result)
        def getenv(name, default = None):
            value = json.decode(forge_repo("getenv", dict(path = name)))
            return default if value == None else value
        def report_progress(status = ""):
            # Progress messages can include environment values.
            pass
        def which(program):
            return json.decode(forge_repo("which", dict(path = program)))
        os = struct(**json.decode(forge_repo("os", {})))
        def metadata(**kwargs):
            return struct(**kwargs)
        def symlink(target, link_name):
            # Preserve binary bytes and permissions for a staged file alias.
            source = ops.local(target)
            if source in files:
                files[ops.local(link_name)] = files[source]
            else:
                create(link_name, read(target), executable = False)
        ctx = struct(_forge_checkout = checkout, watch = watch, extract = extract_archive, delete = delete, patch = apply_patch, symlink = symlink, repo_metadata = metadata, which = which, getenv = getenv, os = os, report_progress = report_progress, path = path, attr = struct(**values), name = values["name"], original_name = name, file = create, read = read, template = template, download = download, download_and_extract = extract, execute = execute)
        implementation(ctx)
        forge_emit_repository("generated", dict(name = name, files = files))
    def declare(name, **options):
        canonical = forge_repository_name(name)
        def run():
            instantiate(name, canonical, options)
        if not forge_defer_repository(name, run):
            run()
    return declare

def maybe(repo_rule, name, **kwargs):
    if not forge_has_repository(name):
        repo_rule(name = name, **kwargs)

def local_repository(**kwargs):
    forge_emit_repository("local_repository", kwargs)

def http_archive(**kwargs):
    forge_emit_repository("http_archive", kwargs)

def http_file(**kwargs):
    forge_emit_repository("http_file", kwargs)

def tag_class(attrs = {}, **kwargs):
    return attrs

def module_extension(implementation, tag_classes = {}, **kwargs):
    return struct(implementation = implementation, tags = tag_classes)

def attr_type(default, is_label = False, label_keys = False):
    def make(**kwargs):
        value = kwargs.get("default", default)
        if label_keys:
            value = {Label(str(k)): v for k, v in value.items()}
        elif is_label and type(value) == "dict":
            value = {k: forge_label_default(str(v)) for k, v in value.items()}
        elif is_label and type(value) == "list":
            value = [forge_label_default(str(v)) for v in value]
        elif is_label and type(value) == "string":
            value = forge_label_default(value)
        return struct(default = value, is_label = is_label, label_keys = label_keys, mandatory = kwargs.get("mandatory", False))
    return make

attr = struct(output = attr_type(None), output_list = attr_type([]), int_list = attr_type([]), string = attr_type(""), label = attr_type(None, is_label = True), label_list = attr_type([], is_label = True), int = attr_type(0), bool = attr_type(False), string_list = attr_type([]), string_dict = attr_type({}), string_list_dict = attr_type({}), string_keyed_label_dict = attr_type({}, is_label = True), label_keyed_string_dict = attr_type({}, label_keys = True))

def _tag_label(value, owner):
    return forge_tag_label("@@" + owner + value if owner and value.startswith("//") else value)

def materialize_tag(schema, values, owner):
    complete = {}
    for key in values:
        if key not in schema:
            fail("unknown tag attribute " + key)
    for key, spec in schema.items():
        if spec.mandatory and key not in values:
            fail("missing tag attribute " + key)
        value = values.get(key, spec.default)
        if spec.label_keys and key in values:
            value = {_tag_label(k, owner): v for k, v in value.items()}
        elif spec.is_label and key in values and value != None:
            if type(value) == "dict":
                value = {k: _tag_label(v, owner) for k, v in value.items()}
            elif type(value) == "list":
                value = [_tag_label(v, owner) for v in value]
            else:
                value = _tag_label(value, owner)
        complete[key] = value
    return struct(**complete)

def forge_call_extension(ext, usage):
    modules = []
    dev_tags = []
    for user in usage["modules"]:
        tags = {key: [] for key in ext.tags}
        for tag in user["tags"]:
            key = tag["tag"]
            value = materialize_tag(ext.tags[key], tag["attrs"], user["owner"])
            tags[key].append(value)
            if tag.get("dev", False):
                dev_tags.append(value)
        modules.append(struct(name = user["name"], version = user["version"], is_root = user["root"], tags = struct(**tags)))
    def metadata(**kwargs):
        return struct(**kwargs)
    ops = _file_ops({})
    def is_dev_dependency(tag):
        return tag in dev_tags
    def download(url, output, sha256 = "", allow_fail = False, block = True, auth = {}):
        if auth:
            fail("authenticated metadata downloads are unsupported")
        urls = [url] if type(url) == "string" else url
        result = json.decode(forge_repo("metadata_download", dict(path = ops.local(output), urls = urls, sha256 = sha256, allow_fail = allow_fail)))
        if result == None:
            status = struct(success = False)
        else:
            ops.create(output, result["content"], executable = False)
            status = struct(success = True, sha256 = result["sha256"])
        return status if block else struct(wait = lambda: status)
    def getenv(name, default = None):
        value = json.decode(forge_repo("getenv", dict(path = name)))
        return default if value == None else value
    os = struct(**json.decode(forge_repo("os", {})))
    def report_progress(status = ""):
        pass
    ext.implementation(struct(root_module_has_non_dev_dependency = usage["root_non_dev"], facts = usage["facts"], path = ops.path, watch = ops.watch, execute = ops.execute, file = ops.create, is_dev_dependency = is_dev_dependency, report_progress = report_progress, download = download, modules = modules, extension_metadata = metadata, read = ops.read, getenv = getenv, os = os))

# Only parse text explicitly provided by a module. No implicit home directory reads.
def parse_netrc(contents, filename = None):
    return json.decode(forge_repo("parse_netrc", dict(contents = contents)))

CANONICAL_ID_DOC = "Optional canonical ID for the downloaded artifact."
DEFAULT_CANONICAL_ID_ENV = "BAZEL_HTTP_RULES_URLS_AS_DEFAULT_CANONICAL_ID"

def get_default_canonical_id(ctx, urls):
    return "" if ctx.getenv(DEFAULT_CANONICAL_ID_ENV) == "0" else " ".join(urls)

def get_auth(ctx, urls):
    # Public pinned downloads only. Never read credentials from the host.
    if getattr(ctx.attr, "netrc", None) or ctx.getenv("NETRC"):
        fail("netrc authentication is unsupported")
    return {}

def read_netrc(ctx, filename):
    # Explicit repository inputs only. An absolute home-directory path cannot
    # bypass the same read policy used for other repository files.
    return parse_netrc(ctx.read(filename), filename)

def read_user_netrc(ctx):
    # The repository evaluator has no ambient user home.
    if ctx.getenv("NETRC"):
        fail("netrc authentication is unsupported")
    return {}

def use_netrc(netrc, urls, patterns):
    if netrc:
        fail("netrc authentication is unsupported")
    return {}

def patch(ctx, patches = None, patch_args = None, patch_cmds = None, **kwargs):
    files = getattr(ctx.attr, "patches", []) if patches == None else patches
    commands = getattr(ctx.attr, "patch_cmds", []) if patch_cmds == None else patch_cmds
    if commands or kwargs.get("patch_cmds_win") or getattr(ctx.attr, "patch_cmds_win", []):
        fail("repository patch commands are unsupported")
    if not files:
        return
    if kwargs.get("patch_tool") or getattr(ctx.attr, "patch_tool", None):
        fail("custom patch tools are unsupported")
    args = getattr(ctx.attr, "patch_args", []) if patch_args == None else patch_args
    if args and (len(args) != 1 or not args[0].startswith("-p")):
        fail("unsupported repository patch arguments")
    strip = int(args[0][2:]) if args else 0
    for patch_file in files:
        ctx.patch(patch_file, strip = strip)

def update_attrs(orig, keys, override):
    result = {k: getattr(orig, k) for k in keys if getattr(orig, k, None) != None}
    result["name"] = orig.name
    result.update(override)
    return result

def workspace_and_buildfile(ctx):
    for key, path in [("workspace_file", "WORKSPACE"), ("build_file", "BUILD.bazel")]:
        source = getattr(ctx.attr, key, None)
        content = getattr(ctx.attr, key + "_content", "")
        if source and content:
            fail("conflicting " + key + " and " + key + "_content")
        if source:
            ctx.file(path, ctx.read(source), executable = False)
        elif content:
            ctx.file(path, content, executable = False)
        elif key == "workspace_file":
            ctx.file(path, 'workspace(name = "{}")\n'.format(ctx.name), executable = False)

def git_repo(ctx, directory):
    return ctx._forge_checkout(directory)
