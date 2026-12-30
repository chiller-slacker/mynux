use std::collections::HashMap;

use mynux_ast::*;

use crate::ParseError;

/// Normalize the structured 0.3 declarations shared by both execution backends.
/// Command lines are deliberately not visited or rewritten.
pub fn normalize_program(program: &mut Program) -> Result<(), Vec<ParseError>> {
    match normalize_inner(program) {
        Ok(()) => Ok(()),
        Err(e) => Err(vec![e]),
    }
}

fn normalize_inner(program: &mut Program) -> Result<(), ParseError> {
    let aliases = collect_aliases(program)?;
    resolve_aliases_in_program(program, &aliases)?;

    let mut interfaces = HashMap::new();
    for item in &program.items {
        if let Stmt::Interface(def) = item {
            if interfaces.insert(def.name.clone(), def.clone()).is_some() {
                return Err(ParseError::new(
                    format!("接口 '{}' 重复定义", def.name),
                    def.span,
                ));
            }
        }
    }
    let mut interface_cache = HashMap::new();
    let mut interface_stack = Vec::new();
    for name in interfaces.keys() {
        flatten_interface(
            name,
            &interfaces,
            &mut interface_cache,
            &mut interface_stack,
        )?;
    }

    let mut classes = HashMap::new();
    let mut positions = HashMap::new();
    for (idx, item) in program.items.iter().enumerate() {
        if let Stmt::Class(def) = item {
            if classes.insert(def.name.clone(), def.clone()).is_some() {
                return Err(ParseError::new(
                    format!("类 '{}' 重复定义", def.name),
                    def.span,
                ));
            }
            positions.insert(def.name.clone(), idx);
        }
    }
    let mut class_cache = HashMap::new();
    let mut class_stack = Vec::new();
    for name in classes.keys() {
        flatten_class(
            name,
            &classes,
            &positions,
            &mut class_cache,
            &mut class_stack,
        )?;
    }

    for def in class_cache.values() {
        for interface_name in &def.implements {
            let interface = interface_cache.get(interface_name).ok_or_else(|| {
                ParseError::new(
                    format!("类 '{}' 实现了未知接口 '{}'", def.name, interface_name),
                    def.span,
                )
            })?;
            validate_interface(def, interface)?;
        }
    }

    for item in &mut program.items {
        match item {
            Stmt::Class(def) => {
                if let Some(flat) = class_cache.get(&def.name) {
                    *def = flat.clone();
                }
            }
            Stmt::Interface(def) => {
                if let Some(flat) = interface_cache.get(&def.name) {
                    def.methods = flat.methods.clone();
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn collect_aliases(program: &Program) -> Result<HashMap<String, String>, ParseError> {
    let mut aliases = HashMap::new();
    for item in &program.items {
        if let Stmt::TypeAlias(def) = item {
            if aliases
                .insert(def.name.clone(), def.target.clone())
                .is_some()
            {
                return Err(ParseError::new(
                    format!("类型别名 '{}' 重复定义", def.name),
                    def.span,
                ));
            }
        }
    }
    for def in program.items.iter().filter_map(|s| match s {
        Stmt::TypeAlias(d) => Some(d),
        _ => None,
    }) {
        let mut seen = vec![def.name.clone()];
        let mut cur = def.target.clone();
        while let Some(next) = aliases.get(&cur) {
            if seen.contains(&cur) {
                return Err(ParseError::new(
                    format!("类型别名存在循环：{} -> {}", seen.join(" -> "), cur),
                    def.span,
                ));
            }
            seen.push(cur.clone());
            cur = next.clone();
        }
    }
    Ok(aliases)
}

fn resolve_type(ty: &mut String, aliases: &HashMap<String, String>) {
    let mut steps = 0;
    while let Some(next) = aliases.get(ty) {
        *ty = next.clone();
        steps += 1;
        if steps > aliases.len() {
            break;
        }
    }
}

fn resolve_aliases_in_program(
    program: &mut Program,
    aliases: &HashMap<String, String>,
) -> Result<(), ParseError> {
    for item in &mut program.items {
        resolve_stmt(item, aliases);
    }
    Ok(())
}

fn resolve_stmt(stmt: &mut Stmt, aliases: &HashMap<String, String>) {
    match stmt {
        Stmt::Let { ty, .. } | Stmt::Const { ty, .. } => {
            if let Some(ty) = ty {
                resolve_type(ty, aliases);
            }
        }
        Stmt::Function(def) => resolve_function(def, aliases),
        Stmt::Class(def) => {
            for field in &mut def.fields {
                resolve_type(&mut field.ty, aliases);
            }
            if let Some(ctor) = &mut def.constructor {
                for p in &mut ctor.params {
                    if let Some(ty) = &mut p.ty {
                        resolve_type(ty, aliases);
                    }
                }
                resolve_block(&mut ctor.body, aliases);
            }
            for method in &mut def.methods {
                resolve_function(method, aliases);
            }
        }
        Stmt::Interface(def) => {
            for method in &mut def.methods {
                resolve_function(method, aliases);
            }
        }
        Stmt::For { body, .. } | Stmt::While { body, .. } => resolve_block(body, aliases),
        Stmt::Throw { .. } | Stmt::Set { .. } => {}
        Stmt::If {
            then_block,
            else_block,
            ..
        } => {
            resolve_block(then_block, aliases);
            if let Some(block) = else_block {
                resolve_block(block, aliases);
            }
        }
        Stmt::Match { cases, default, .. } => {
            for case in cases {
                resolve_block(&mut case.body, aliases);
            }
            if let Some(block) = default {
                resolve_block(block, aliases);
            }
        }
        Stmt::Try {
            body, catch_block, ..
        } => {
            resolve_block(body, aliases);
            resolve_block(catch_block, aliases);
        }
        _ => {}
    }
}

fn resolve_block(block: &mut Block, aliases: &HashMap<String, String>) {
    for stmt in &mut block.stmts {
        resolve_stmt(stmt, aliases);
    }
}

fn resolve_function(def: &mut FunctionDef, aliases: &HashMap<String, String>) {
    for p in &mut def.params {
        if let Some(ty) = &mut p.ty {
            resolve_type(ty, aliases);
        }
    }
    if let Some(ty) = &mut def.returns {
        resolve_type(ty, aliases);
    }
    resolve_block(&mut def.body, aliases);
}

fn flatten_interface(
    name: &str,
    defs: &HashMap<String, InterfaceDef>,
    cache: &mut HashMap<String, InterfaceDef>,
    stack: &mut Vec<String>,
) -> Result<InterfaceDef, ParseError> {
    if let Some(def) = cache.get(name) {
        return Ok(def.clone());
    }
    let original = defs
        .get(name)
        .ok_or_else(|| ParseError::new(format!("未知接口 '{}'", name), Span::default()))?;
    if stack.iter().any(|n| n == name) {
        return Err(ParseError::new(
            format!("接口继承存在循环：{} -> {}", stack.join(" -> "), name),
            original.span,
        ));
    }
    stack.push(name.to_string());
    let mut flat = original.clone();
    flat.methods.clear();
    for parent in &original.extends {
        let parent_def = flatten_interface(parent, defs, cache, stack)?;
        for method in parent_def.methods {
            add_interface_method(&mut flat.methods, method);
        }
    }
    for method in &original.methods {
        add_interface_method(&mut flat.methods, method.clone());
    }
    stack.pop();
    cache.insert(name.to_string(), flat.clone());
    Ok(flat)
}

fn add_interface_method(methods: &mut Vec<FunctionDef>, method: FunctionDef) {
    if let Some(existing) = methods.iter_mut().find(|m| m.name == method.name) {
        *existing = method;
    } else {
        methods.push(method);
    }
}

fn flatten_class(
    name: &str,
    defs: &HashMap<String, ClassDef>,
    positions: &HashMap<String, usize>,
    cache: &mut HashMap<String, ClassDef>,
    stack: &mut Vec<String>,
) -> Result<ClassDef, ParseError> {
    if let Some(def) = cache.get(name) {
        return Ok(def.clone());
    }
    let original = defs.get(name).unwrap();
    if stack.iter().any(|n| n == name) {
        return Err(ParseError::new(
            format!("类继承存在循环：{} -> {}", stack.join(" -> "), name),
            original.span,
        ));
    }
    stack.push(name.to_string());
    let mut flat = original.clone();
    if let Some(parent) = &original.extends {
        // A parent that is not defined in this same source file is an external
        // module-qualified class (`utils.Base`); it is resolved and attached at
        // runtime, so this front-end pass must not flatten or reject it here.
        match defs.get(parent) {
            Some(_) => {
                if positions[parent] > positions[name] {
                    return Err(ParseError::new(
                        format!(
                            "父类 '{}' 必须先于子类 '{}' 定义，保证两个后端顺序一致",
                            parent, name
                        ),
                        original.span,
                    ));
                }
                let parent_flat = flatten_class(parent, defs, positions, cache, stack)?;
                flat.fields = parent_flat.fields.clone();
                flat.methods = parent_flat.methods.clone();
                flat.constructor = parent_flat.constructor.clone();
                for field in &original.fields {
                    if flat.fields.iter().any(|f| f.name == field.name) {
                        return Err(ParseError::new(
                            format!("字段 '{}.{}' 与继承字段重复", name, field.name),
                            field.span,
                        ));
                    }
                    flat.fields.push(field.clone());
                }
                for method in &original.methods {
                    if let Some(existing) = flat.methods.iter_mut().find(|m| m.name == method.name)
                    {
                        *existing = method.clone();
                    } else {
                        flat.methods.push(method.clone());
                    }
                }
                if original.constructor.is_some() {
                    flat.constructor = original.constructor.clone();
                }
            }
            None => {
                // External parent: keep the local declaration as-is; runtime
                // class resolution validates that the imported class exists.
            }
        }
    }
    stack.pop();
    cache.insert(name.to_string(), flat.clone());
    Ok(flat)
}

fn validate_interface(class: &ClassDef, interface: &InterfaceDef) -> Result<(), ParseError> {
    for required in &interface.methods {
        let actual = class
            .methods
            .iter()
            .find(|m| m.name == required.name)
            .ok_or_else(|| {
                ParseError::new(
                    format!(
                        "类 '{}' 实现 '{}' 时缺少方法 '{}'",
                        class.name, interface.name, required.name
                    ),
                    class.span,
                )
            })?;
        if actual.params.len() != required.params.len() {
            return Err(ParseError::new(
                format!(
                    "类 '{}.{}' 参数个数为 {}，接口 '{}.{}' 要求 {}",
                    class.name,
                    actual.name,
                    actual.params.len(),
                    interface.name,
                    required.name,
                    required.params.len()
                ),
                actual.span,
            ));
        }
        for (a, r) in actual.params.iter().zip(&required.params) {
            if a.ty != r.ty {
                return Err(ParseError::new(
                    format!(
                        "类 '{}.{}' 参数 '{}' 类型 {:?} 与接口要求 {:?} 不一致",
                        class.name, actual.name, a.name, a.ty, r.ty
                    ),
                    a.span,
                ));
            }
        }
        if actual.returns != required.returns {
            return Err(ParseError::new(
                format!(
                    "类 '{}.{}' 返回类型 {:?} 与接口要求 {:?} 不一致",
                    class.name, actual.name, actual.returns, required.returns
                ),
                actual.span,
            ));
        }
    }
    Ok(())
}
