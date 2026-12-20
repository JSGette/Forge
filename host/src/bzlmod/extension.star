# Repository implementations are evaluated in Starlark. File publication and
# archive verification stay in Rust and happen after evaluation succeeds.
def repository_rule(implementation, attrs = {}, **kwargs):
    def instantiate(name, **options):
        values = {k: spec.default for k, spec in attrs.items()}
        values.update(options)
        values["name"] = name
        files = {}
        def create(path, content = "", executable = True, **kwargs):
            files[path] = dict(content = content, executable = executable)
        def fail_execution(*args, **kwargs):
            fail("repository_ctx.execute is unavailable")
        ctx = struct(attr = struct(**values), name = name, original_name = name, file = create, execute = fail_execution)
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
    ext.implementation(struct(modules = modules, extension_metadata = metadata))
