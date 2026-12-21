# Repository implementations are evaluated in Starlark. File publication and
# archive verification stay in Rust and happen after evaluation succeeds.
def Label(label):
    return label

def repository_rule(implementation, attrs = {}, **kwargs):
    def instantiate(name, **options):
        values = dict(**{k: spec.default for k, spec in attrs.items()})
        for key in options:
            if key not in attrs:
                fail("unknown repository attribute " + key)
        for k, spec in attrs.items():
            if spec.mandatory and k not in options:
                fail("missing repository attribute " + k)
        values.update(options)
        values["name"] = name
        files = {}
        def create(path, content = "", executable = True, **kwargs):
            files[path] = dict(content = content, executable = executable)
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
        def extract(url, output = "", sha256 = "", stripPrefix = "", strip_prefix = "", type = "", integrity = ""):
            files.update(json.decode(forge_repo("extract", dict(urls = urls(url), path = output, sha256 = sha256, strip_prefix = strip_prefix or stripPrefix, type = type, integrity = integrity))))
            return struct(success = True, sha256 = sha256)
        def execute(arguments, environment = {}, quiet = True):
            result = json.decode(forge_repo("execute", dict(files = files, arguments = arguments, environment = environment)))
            files.clear()
            files.update(result["files"])
            return struct(return_code = result["return_code"], stdout = result["stdout"], stderr = result["stderr"])
        ctx = struct(attr = struct(**values), name = name, original_name = name, file = create, read = read, template = template, download = download, download_and_extract = extract, execute = execute)
        implementation(ctx)
        forge_emit_repository("generated", dict(name = name, files = files))
    return instantiate

def local_repository(**kwargs):
    forge_emit_repository("local_repository", kwargs)

def http_archive(**kwargs):
    forge_emit_repository("http_archive", kwargs)

def tag_class(attrs = {}, **kwargs):
    return attrs

def module_extension(implementation, tag_classes = {}, **kwargs):
    return struct(implementation = implementation, tags = tag_classes)

def attr_type(default):
    def make(**kwargs):
        return struct(default = kwargs.get("default", default), mandatory = kwargs.get("mandatory", False))
    return make

attr = struct(string = attr_type(""), label = attr_type(None), label_list = attr_type([]), int = attr_type(0), bool = attr_type(False), string_list = attr_type([]), string_dict = attr_type({}))

def materialize_tag(schema, values):
    complete = {}
    for key in values:
        if key not in schema:
            fail("unknown tag attribute " + key)
    for key, spec in schema.items():
        if spec.mandatory and key not in values:
            fail("missing tag attribute " + key)
        complete[key] = values.get(key, spec.default)
    return struct(**complete)

def forge_call_extension(ext, users):
    modules = []
    for user in users:
        tags = {key: [] for key in ext.tags}
        for tag in user["tags"]:
            key = tag["tag"]
            tags[key].append(materialize_tag(ext.tags[key], tag["attrs"]))
        modules.append(struct(name = user["name"], version = user["version"], is_root = user["root"], tags = struct(**tags)))
    def metadata(**kwargs):
        return struct(**kwargs)
    def read(label, **kwargs):
        return json.decode(forge_repo("read", dict(path = label, files = {})))
    ext.implementation(struct(modules = modules, extension_metadata = metadata, read = read))
