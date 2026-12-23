# Definitions shared by BUILD files and module extensions.
def DefaultInfo(**fields):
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
RunEnvironmentInfo = provider(fields = ["environment", "inherited_environment"])

def subrule(implementation, **kwargs):
    def invoke(*args, **kw):
        fail("subrule execution is unsupported")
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
        implementation(name = name, visibility = visibility, **values)
    return call
