# Evaluated separately for each included file. Module directives are recorded
# in source order. The resolver owns graph-wide selection and repository names.
forge_events = []

def _directive(op):
    def call(*args, **attrs):
        forge_events.append(dict(op = op, args = list(args), attrs = attrs))
    return call

module = _directive("module")
bazel_dep = _directive("bazel_dep")
flag_alias = _directive("flag_alias")
include = _directive("include")
register_toolchains = _directive("register_toolchains")
register_execution_platforms = _directive("register_execution_platforms")
local_path_override = _directive("local_path_override")
single_version_override = _directive("single_version_override")
multiple_version_override = _directive("multiple_version_override")
archive_override = _directive("archive_override")
git_override = _directive("git_override")
bazel_compatibility = _directive("bazel_compatibility")

def use_repo_rule(bzl_file, rule_name):
    def apply(**kwargs):
        forge_events.append(dict(op = "repository", file = bzl_file, rule = rule_name, attrs = kwargs))
    return apply

def _tag(ext, tag, dev):
    def apply(**attrs):
        forge_events.append(dict(op = "tag", ext = ext, tag = tag, attrs = attrs, dev = dev))
    return apply

def use_extension(extension_bzl_file, extension_name, **kwargs):
    ext = extension_bzl_file + "%" + extension_name
    if kwargs.get("isolate", False):
        ext += "#" + str(len(forge_events))
    forge_events.append(dict(op = "extension", ext = ext, attrs = kwargs))
    return struct(_id = ext, **{k: _tag(ext, k, kwargs.get("dev_dependency", False)) for k in _methods})

def use_repo(extension_proxy, *args, **kwargs):
    forge_events.append(dict(op = "use_repo", ext = extension_proxy._id, args = list(args), attrs = kwargs))

def inject_repo(extension_proxy, *args, **kwargs):
    forge_events.append(dict(op = "inject_repo", ext = extension_proxy._id, args = list(args), attrs = kwargs))

def override_repo(extension_proxy, *args, **kwargs):
    forge_events.append(dict(op = "override_repo", ext = extension_proxy._id, args = list(args), attrs = kwargs))
