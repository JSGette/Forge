def _cc_value(scope, name):
    if not name:
        return None
    if name in scope:
        return scope[name]
    parts = name.split(".")
    for n in range(len(parts) - 1, 0, -1):
        parent = ".".join(parts[:n])
        if parent in scope:
            value = scope[parent]
            for field in parts[n:]:
                value = value.get(field) if type(value) == "dict" else getattr(value, field, None)
            return value
    return None

def _cc_expand(template, scope):
    literal = True
    result = ""
    for i, part in enumerate(template.split("%")):
        if i == 0:
            result = part
        elif not literal:
            result += "%" + part
            literal = True
        elif not part:
            literal = False
        else:
            name, close, rest = part.partition("}")
            if not name.startswith("{") or not close:
                fail("invalid C++ flag " + template)
            value = _cc_value(scope, name[1:])
            if value == None or type(value) in ["list", "depset", "dict"]:
                fail("expected scalar C++ variable " + name[1:])
            result += (value.path if type(value) == "File" else str(value)) + rest
    if not literal:
        fail("unescaped % in " + template)
    return result

def _cc_enabled(group, scope):
    if group.expand_if_available and _cc_value(scope, group.expand_if_available) == None:
        return False
    if group.expand_if_not_available and _cc_value(scope, group.expand_if_not_available) != None:
        return False
    if group.expand_if_true and not _cc_value(scope, group.expand_if_true):
        return False
    if group.expand_if_false and _cc_value(scope, group.expand_if_false) not in [False, 0, ""]:
        return False
    eq = group.expand_if_equal
    return not eq or _cc_value(scope, eq.name) == eq.value

def _cc_flags(groups, variables):
    # Avoid recursion while preserving the original order at each level.
    current = [(group, variables) for group in groups]
    for _ in range(64):
        if all([type(item) == "string" for item in current]):
            return current
        following = []
        for item in current:
            if type(item) == "string":
                following.append(item)
                continue
            group, scope = item
            if not _cc_enabled(group, scope):
                continue
            key = group.iterate_over
            items = _cc_value(scope, key) if key else [None]
            if type(items) == "depset":
                items = items.to_list()
            if type(items) not in ["list", "tuple"]:
                fail("expected sequence for C++ variable " + key)
            for value in items:
                local = scope
                if key:
                    local = dict(scope)
                    local[key] = value
                following.extend([_cc_expand(flag, local) for flag in group.flags])
                following.extend([(child, local) for child in group.flag_groups])
        current = following
    fail("too many nested C++ flag groups")

# Feature selection for native C++ toolchains. Features and action configs
# share one namespace, and must satisfy all implications and one alternative
# prerequisite set. Only requested nodes or their implications are enabled.
def _cc_features(toolchain_config_info, tools_directory):
    features = toolchain_config_info._features_DO_NOT_USE
    actions = {a.action_name: a for a in toolchain_config_info._action_configs_DO_NOT_USE}
    nodes = {f.name: f for f in features}
    if len(nodes) != len(features) or len(actions) != len(toolchain_config_info._action_configs_DO_NOT_USE):
        fail("duplicate C++ feature or action")
    for name in actions:
        if name in nodes:
            fail("C++ feature conflicts with action " + name)
    nodes.update(actions)

    def configure_features(requested_features):
        requested = {name: True for name in requested_features}
        candidates = dict(nodes)
        for _ in range(len(nodes) + 1):
            # Recompute reachability when a requirement fails. This also
            # removes implied cycles whose last requesting parent vanished.
            enabled = {name: True for name in requested if name in candidates}
            pending = enabled.keys()
            for _i in range(len(nodes)):
                if not pending:
                    break
                next_names = []
                for name in pending:
                    for child in nodes[name].implies:
                        if child in candidates and child not in enabled:
                            enabled[child] = True
                            next_names.append(child)
                pending = next_names
            invalid = []
            for name in enabled:
                requires = getattr(nodes[name], "requires", [])
                if any([child not in enabled for child in nodes[name].implies]):
                    invalid.append(name)
                elif requires and not any([all([dep in enabled for dep in req.features]) for req in requires]):
                    invalid.append(name)
            if not invalid:
                break
            for name in invalid:
                candidates.pop(name)
        provided = {}
        for name in enabled:
            for symbol in [name] + getattr(nodes[name], "provides", []):
                if symbol in provided and provided[symbol] != name:
                    fail("multiple C++ features provide " + symbol)
                provided[symbol] = name
        def matches(groups):
            return not groups or any([
                all([f in enabled for f in group.features]) and
                not any([f in enabled for f in group.not_features])
                for group in groups
            ])
        def action_enabled(action_name):
            return action_name in actions and action_name in enabled
        def tool(action_name):
            if not action_enabled(action_name):
                fail("C++ action not enabled: " + action_name)
            for value in actions[action_name].tools:
                if matches(value.with_features):
                    return value
            fail("no matching C++ tool for " + action_name)
        def tool_path(action_name):
            value = tool(action_name)
            if value.tool != None:
                return value.tool.path
            if value.path.startswith("/") or not tools_directory:
                return value.path
            return tools_directory.rstrip("/") + "/" + value.path
        def command_line(action_name, variables):
            groups = []
            if action_enabled(action_name):
                for flag_set in actions[action_name].flag_sets:
                    if matches(flag_set.with_features):
                        groups.extend(flag_set.flag_groups)
            for feature in features:
                if feature.name in enabled:
                    for flag_set in feature.flag_sets:
                        if action_name in flag_set.actions and matches(flag_set.with_features):
                            groups.extend(flag_set.flag_groups)
            return _cc_flags(groups, variables)
        def environment(action_name, variables):
            env = {}
            for feature in features:
                if feature.name not in enabled:
                    continue
                for env_set in feature.env_sets:
                    if action_name in env_set.actions and matches(env_set.with_features):
                        for entry in env_set.env_entries:
                            if not entry.expand_if_available or _cc_value(variables, entry.expand_if_available) != None:
                                env[entry.key] = _cc_expand(entry.value, variables)
            return env
        return struct(
            command_line = command_line,
            environment = environment,
            is_enabled = lambda feature_name: feature_name in enabled,
            is_requested = lambda feature_name: feature_name in requested,
            action_enabled = action_enabled,
            tool_path = tool_path,
            requirements = lambda action_name: tool(action_name).execution_requirements,
        )
    return struct(configure_features = configure_features)
