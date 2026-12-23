# Repository implementations are evaluated in Starlark. File publication and
# archive verification stay in Rust and happen after evaluation succeeds.
Label = forge_extension_label

# A shared .bzl may export both repository rules and BUILD rules.
def visibility(value):
    pass

def rule(implementation, **kwargs):
    def instantiate(**attrs):
        fail("BUILD rules cannot be instantiated during module resolution")
    return instantiate

def repository_rule(implementation, attrs = {}, **kwargs):
    def instantiate(name, **options):
        if not forge_wants_repository(name):
            forge_emit_repository("deferred", dict(name = name))
            return
        options = {k: v for k, v in options.items() if v != None}
        values = {k: spec.default for k, spec in attrs.items()}
        for key in options:
            if key not in attrs:
                fail("unknown repository attribute " + key)
        for k, spec in attrs.items():
            if spec.mandatory and k not in options:
                fail("missing repository attribute " + k)
        values.update(options)
        values["name"] = name
        files = {}
        def create(path, content = "", executable = True, legacy_utf8 = True, **kwargs):
            files[path] = dict(content = content, executable = executable, legacy_utf8 = legacy_utf8)
        def extract_zip(archive, rename_files = {}):
            files.update(json.decode(forge_repo("extract_zip", dict(path = archive, archive = files[archive], rename_files = rename_files))))
        def delete(path):
            return files.pop(path, None) != None
        def read(path, **kwargs):
            return json.decode(forge_repo("read", dict(path = path, files = files)))
        def template(path, template, substitutions = {}, executable = True, **kwargs):
            content = read(template)
            for k, v in substitutions.items():
                content = content.replace(k, v)
            create(path, content, executable)
        def urls(url):
            return [url] if type(url) == "string" else url
        def download(url, output, sha256, executable = False):
            files[output] = json.decode(forge_repo("download", dict(urls = urls(url), sha256 = sha256, executable = executable)))
            return struct(success = True, sha256 = sha256)
        def extract(url, output = "", sha256 = "", stripPrefix = "", strip_prefix = "", type = "", integrity = "", canonical_id = "", auth = {}):
            if auth:
                fail("authenticated repository downloads are unsupported")
            files.update(json.decode(forge_repo("extract", dict(urls = urls(url), path = output, sha256 = sha256, strip_prefix = strip_prefix or stripPrefix, type = type, integrity = integrity, canonical_id = canonical_id))))
            return struct(success = True, sha256 = sha256)
        def apply_patch(patch_file, strip = 0):
            result = json.decode(forge_repo("patch", dict(files = files, patch = read(patch_file), strip = strip)))
            files.clear()
            files.update(result)
        def execute(arguments, environment = {}, quiet = True):
            result = json.decode(forge_repo("execute", dict(files = files, arguments = arguments, environment = environment)))
            files.clear()
            files.update(result["files"])
            return struct(return_code = result["return_code"], stdout = result["stdout"], stderr = result["stderr"])
        def getenv(name, default = None):
            value = json.decode(forge_repo("getenv", dict(path = name)))
            return default if value == None else value
        def report_progress(status = ""):
            # Progress messages can include environment values.
            pass
        def which(program):
            return json.decode(forge_repo("which", dict(path = program)))
        def path(value):
            name = str(value)
            exists = name in files or json.decode(forge_repo("exists", dict(path = name)))
            return forge_repo_path(name, exists)
        def watch(value):
            if str(value) not in files:
                forge_repo("watch", dict(path = str(value)))
        os = struct(**json.decode(forge_repo("os", {})))
        def metadata(**kwargs):
            return struct(**kwargs)
        def symlink(target, link_name):
            # Repository publication uses regular files. Snapshot text inputs.
            create(link_name, read(target), executable = False)
        ctx = struct(watch = watch, extract = extract_zip, delete = delete, patch = apply_patch, symlink = symlink, repo_metadata = metadata, which = which, getenv = getenv, os = os, report_progress = report_progress, path = path, attr = struct(**values), name = name, original_name = name, file = create, read = read, template = template, download = download, download_and_extract = extract, execute = execute)
        implementation(ctx)
        forge_emit_repository("generated", dict(name = name, files = files))
    return instantiate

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

def attr_type(default, is_label = False):
    def make(**kwargs):
        value = kwargs.get("default", default)
        if is_label and type(value) == "dict":
            value = {k: forge_label_default(str(v)) for k, v in value.items()}
        elif is_label and type(value) == "list":
            value = [forge_label_default(str(v)) for v in value]
        elif is_label and type(value) == "string":
            value = forge_label_default(value)
        return struct(default = value, is_label = is_label, mandatory = kwargs.get("mandatory", False))
    return make

attr = struct(string = attr_type(""), label = attr_type(None, is_label = True), label_list = attr_type([], is_label = True), int = attr_type(0), bool = attr_type(False), string_list = attr_type([]), string_dict = attr_type({}), string_list_dict = attr_type({}), string_keyed_label_dict = attr_type({}, is_label = True))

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
        if spec.is_label and key in values and value != None:
            if type(value) == "dict":
                value = {k: _tag_label(v, owner) for k, v in value.items()}
            elif type(value) == "list":
                value = [_tag_label(v, owner) for v in value]
            else:
                value = _tag_label(value, owner)
        complete[key] = value
    return struct(**complete)

def forge_call_extension(ext, users):
    modules = []
    for user in users:
        tags = {key: [] for key in ext.tags}
        for tag in user["tags"]:
            key = tag["tag"]
            tags[key].append(materialize_tag(ext.tags[key], tag["attrs"], user["owner"]))
        modules.append(struct(name = user["name"], version = user["version"], is_root = user["root"], tags = struct(**tags)))
    def metadata(**kwargs):
        return struct(**kwargs)
    downloads = {}
    def download(url, output, sha256 = "", allow_fail = False):
        urls = [url] if type(url) == "string" else url
        result = json.decode(forge_repo("metadata_download", dict(path = output, urls = urls, sha256 = sha256, allow_fail = allow_fail)))
        if result == None:
            return struct(success = False)
        downloads[output] = result["content"]
        return struct(success = True, sha256 = result["sha256"])
    def read(label, **kwargs):
        if label in downloads:
            return downloads[label]
        return json.decode(forge_repo("read", dict(path = label, files = {})))
    def getenv(name, default = None):
        value = json.decode(forge_repo("getenv", dict(path = name)))
        return default if value == None else value
    os = struct(**json.decode(forge_repo("os", {})))
    ext.implementation(struct(download = download, modules = modules, extension_metadata = metadata, read = read, getenv = getenv, os = os))

# Only parse text explicitly provided by a module. No implicit home directory reads.
def parse_netrc(contents, filename = None):
    return json.decode(forge_repo("parse_netrc", dict(contents = contents)))

DEFAULT_CANONICAL_ID_ENV = "BAZEL_HTTP_RULES_URLS_AS_DEFAULT_CANONICAL_ID"

def get_default_canonical_id(ctx, urls):
    return "" if ctx.getenv(DEFAULT_CANONICAL_ID_ENV) == "0" else " ".join(urls)

def get_auth(ctx, urls):
    # Public pinned downloads only. Never read credentials from the host.
    if getattr(ctx.attr, "netrc", None) or ctx.getenv("NETRC"):
        fail("netrc authentication is unsupported")
    return {}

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
