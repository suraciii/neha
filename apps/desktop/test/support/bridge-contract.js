// Static readers for the cross-stack bridge contract.
//
// The desktop shell's preload bridge and the Web UI's bridge interfaces are
// checked by parsing both sides with the TypeScript compiler's AST instead of
// hand-rolled regular expressions. Anything the readers do not understand
// (spreads in a bridge object, computed or template keys, dynamic or
// interpolated refusal codes, unrecognized interface members) throws
// `ContractSyntaxError`: the gate fails closed rather than silently dropping a
// member or a code.
const fs = require("node:fs");
const path = require("node:path");
const { API } = require("typescript/sync");
const { SyntaxKind } = require("typescript/ast");

const DESKTOP_ROOT = path.resolve(__dirname, "../..");

class ContractSyntaxError extends Error {}

const UNWRAP_KINDS = new Set([
  SyntaxKind.ParenthesizedExpression,
  SyntaxKind.AsExpression,
  SyntaxKind.SatisfiesExpression,
  SyntaxKind.NonNullExpression,
  SyntaxKind.TypeAssertionExpression,
]);

const FUNCTION_KINDS = new Set([
  SyntaxKind.FunctionDeclaration,
  SyntaxKind.FunctionExpression,
  SyntaxKind.ArrowFunction,
  SyntaxKind.MethodDeclaration,
  SyntaxKind.Constructor,
  SyntaxKind.GetAccessor,
  SyntaxKind.SetAccessor,
]);

function unwrap(node) {
  let current = node;
  while (current && UNWRAP_KINDS.has(current.kind)) current = current.expression;
  return current;
}

function isFunctionLike(node) {
  return Boolean(node) && FUNCTION_KINDS.has(node.kind);
}

function enclosingFunction(node) {
  let current = node.parent;
  while (current) {
    if (isFunctionLike(current)) return current;
    current = current.parent;
  }
  return null;
}

function nameOf(node) {
  if (!node) return null;
  if (node.kind === SyntaxKind.Identifier) return node.text;
  if (
    node.kind === SyntaxKind.StringLiteral ||
    node.kind === SyntaxKind.NoSubstitutionTemplateLiteral
  ) {
    return node.text;
  }
  return null;
}

function declaresName(fn, name) {
  if (!fn) return false;
  if (
    fn.parameters?.some(
      (param) =>
        param.name && param.name.kind === SyntaxKind.Identifier && param.name.text === name,
    )
  ) {
    return true;
  }
  if (!fn.body) return false;
  let found = false;
  const walk = (node) => {
    if (found) return;
    if (isFunctionLike(node)) return;
    if (
      node.kind === SyntaxKind.VariableDeclaration &&
      node.name &&
      node.name.kind === SyntaxKind.Identifier &&
      node.name.text === name
    ) {
      found = true;
      return;
    }
    node.forEachChild(walk);
  };
  walk(fn.body);
  return found;
}

function scopeBody(scope) {
  return scope.kind === SyntaxKind.SourceFile ? scope : (scope.body ?? scope);
}

class BridgeContract {
  constructor() {
    this.api = new API({ cwd: DESKTOP_ROOT });
    this.cache = new Map();
    this.leases = [];
    this.synthetic = 0;
  }

  close() {
    for (const entry of this.leases) entry.sf.dispose?.();
    for (const entry of this.cache.values()) entry.sf.dispose?.();
    this.leases = [];
    this.cache.clear();
    this.api.close();
  }

  parseFile(filePath) {
    const key = path.resolve(filePath);
    if (this.cache.has(key)) return this.cache.get(key);
    const text = fs.readFileSync(key, "utf8");
    const entry = this.createEntry(key, text);
    this.cache.set(key, entry);
    return entry;
  }

  parseText(fileName, text) {
    const key = path.isAbsolute(fileName) ? fileName : path.join(DESKTOP_ROOT, fileName);
    const entry = this.createEntry(key, text);
    this.leases.push(entry);
    return entry;
  }

  createEntry(filePath, text) {
    const sf = this.api.createSourceFile(path.basename(filePath), text);
    return { filePath, root: sf.sourceFile, sf };
  }

  lineOf(entry, node) {
    return entry.root.getLineAndCharacterOfPosition(node.getStart(entry.root)).line + 1;
  }

  describe(entry, node) {
    return `${path.relative(DESKTOP_ROOT, entry.filePath)}:${this.lineOf(entry, node)}`;
  }

  fail(entry, node, message) {
    throw new ContractSyntaxError(`${this.describe(entry, node)}: ${message}`);
  }

  /** The top-level member names of one exported TypeScript interface. */
  interfaceMembersFromSource(fileName, text, interfaceName) {
    const entry = this.parseText(fileName, text);
    return this.interfaceMembersOfEntry(entry, interfaceName);
  }

  interfaceMembers(filePath, interfaceName) {
    return this.interfaceMembersOfEntry(this.parseFile(filePath), interfaceName);
  }

  /** The keys of one `const NAME = { ... }` table in a TypeScript file. */
  errorTableKeys(filePath, tableName) {
    const entry = this.parseFile(filePath);
    const matches = [];
    const walk = (node) => {
      if (
        node.kind === SyntaxKind.VariableDeclaration &&
        node.name &&
        node.name.kind === SyntaxKind.Identifier &&
        node.name.text === tableName
      ) {
        matches.push(node);
      }
      node.forEachChild(walk);
    };
    walk(entry.root);
    if (matches.length !== 1) {
      this.fail(entry, entry.root, `expected one table ${tableName}, found ${matches.length}`);
    }
    const initializer = unwrap(matches[0].initializer);
    if (!initializer || initializer.kind !== SyntaxKind.ObjectLiteralExpression) {
      this.fail(entry, matches[0], `table ${tableName} is not an object literal`);
    }
    const keys = [];
    for (const property of initializer.properties) {
      if (property.kind === SyntaxKind.SpreadAssignment) {
        this.fail(entry, property, `table ${tableName} uses spread`);
      }
      if (property.kind !== SyntaxKind.PropertyAssignment) {
        this.fail(entry, property, `unsupported property in table ${tableName}`);
      }
      const key = nameOf(property.name);
      if (key === null) this.fail(entry, property, `unsupported key in table ${tableName}`);
      keys.push(key);
    }
    return keys;
  }

  interfaceMembersOfEntry(entry, interfaceName) {
    const matches = [];
    const walk = (node) => {
      if (
        node.kind === SyntaxKind.InterfaceDeclaration &&
        node.name &&
        node.name.text === interfaceName
      ) {
        matches.push(node);
      }
      node.forEachChild(walk);
    };
    walk(entry.root);
    if (matches.length !== 1) {
      this.fail(
        entry,
        entry.root,
        `expected one interface ${interfaceName}, found ${matches.length}`,
      );
    }
    const declaration = matches[0];
    if (declaration.heritageClauses && declaration.heritageClauses.length > 0) {
      this.fail(entry, declaration, `interface ${interfaceName} extends another interface`);
    }
    if (declaration.typeParameters && declaration.typeParameters.length > 0) {
      this.fail(entry, declaration, `interface ${interfaceName} has type parameters`);
    }
    const names = [];
    for (const member of declaration.members) {
      if (
        member.kind !== SyntaxKind.MethodSignature &&
        member.kind !== SyntaxKind.PropertySignature
      ) {
        this.fail(
          entry,
          member,
          `unsupported member in interface ${interfaceName}: ${SyntaxKind[member.kind] ?? member.kind}`,
        );
      }
      const name = nameOf(member.name);
      if (name === null) {
        this.fail(entry, member, `unsupported member name in interface ${interfaceName}`);
      }
      names.push(name);
    }
    return names.sort();
  }

  /** Exposed bridge objects by `pageKind` branch, with fail-closed parsing. */
  preloadExposuresFromSource(fileName, text) {
    const entry = this.parseText(fileName, text);
    return this.preloadExposuresOfEntry(entry);
  }

  preloadExposures(filePath) {
    return this.preloadExposuresOfEntry(this.parseFile(filePath));
  }

  preloadExposuresOfEntry(entry) {
    const exposeCalls = [];
    const walkExposeCalls = (node) => {
      if (node.kind === SyntaxKind.CallExpression) {
        if (this.memberName(node.expression) === "exposeInMainWorld") exposeCalls.push(node);
      }
      node.forEachChild(walkExposeCalls);
    };
    walkExposeCalls(entry.root);
    const checkContextBridgeUse = (node) => {
      if (
        node.kind === SyntaxKind.Identifier &&
        node.text === "contextBridge" &&
        !this.isRecognizedContextBridgeUse(node, entry)
      ) {
        this.fail(
          entry,
          node,
          "unrecognized contextBridge use; only contextBridge.exposeInMainWorld(...) is allowed",
        );
      }
      node.forEachChild(checkContextBridgeUse);
    };
    checkContextBridgeUse(entry.root);

    const branches = new Map();
    const collected = new Set();
    const walkBranches = (node) => {
      if (node.kind === SyntaxKind.IfStatement) {
        const kinds = this.pageKindValues(node.expression, entry);
        if (kinds.length > 1) {
          this.fail(entry, node.expression, "pageKind branch compares more than one kind");
        }
        if (kinds.length === 1) {
          const kind = kinds[0];
          if (branches.has(kind)) this.fail(entry, node, `duplicate pageKind branch ${kind}`);
          const exposed = {};
          const walkExposed = (child) => {
            if (child.kind === SyntaxKind.CallExpression) {
              if (this.memberName(child.expression) === "exposeInMainWorld") {
                const [bridge, keys] = this.exposeCall(child, entry);
                if (Object.hasOwn(exposed, bridge)) {
                  this.fail(entry, child, `duplicate bridge ${bridge} in ${kind}`);
                }
                exposed[bridge] = keys;
                collected.add(child);
              }
            }
            child.forEachChild(walkExposed);
          };
          walkExposed(node.thenStatement);
          branches.set(kind, exposed);
        }
      }
      node.forEachChild(walkBranches);
    };
    walkBranches(entry.root);

    if (collected.size !== exposeCalls.length) {
      this.fail(
        entry,
        entry.root,
        "an exposeInMainWorld call is outside a recognized pageKind branch",
      );
    }
    return branches;
  }

  memberName(node) {
    const member = unwrap(node);
    if (!member) return null;
    if (member.kind === SyntaxKind.PropertyAccessExpression) {
      return member.name ? member.name.text : null;
    }
    if (member.kind === SyntaxKind.ElementAccessExpression) {
      const argument = unwrap(member.argumentExpression);
      if (
        argument &&
        (argument.kind === SyntaxKind.StringLiteral ||
          argument.kind === SyntaxKind.NoSubstitutionTemplateLiteral)
      ) {
        return argument.text;
      }
    }
    return null;
  }

  isRecognizedContextBridgeUse(identifier, entry) {
    const parent = identifier.parent;
    if (!parent) return false;
    // The `require("electron")` destructuring binds the name once.
    if (parent.kind === SyntaxKind.BindingElement) return true;
    if (
      parent.kind !== SyntaxKind.PropertyAccessExpression &&
      parent.kind !== SyntaxKind.ElementAccessExpression
    ) {
      return false;
    }
    if (
      !parent.expression ||
      parent.expression.kind !== SyntaxKind.Identifier ||
      parent.expression.text !== "contextBridge" ||
      this.memberName(parent) !== "exposeInMainWorld"
    ) {
      return false;
    }
    const call = parent.parent;
    if (!call || call.kind !== SyntaxKind.CallExpression) return false;
    const callee = unwrap(call.expression);
    return (
      callee.kind === parent.kind && callee.getStart(entry.root) === parent.getStart(entry.root)
    );
  }

  pageKindValues(condition, entry) {
    const values = [];
    let sawPageKind = false;
    const walk = (node) => {
      if (node.kind === SyntaxKind.BinaryExpression) {
        const op = node.operatorToken?.kind;
        if (op === SyntaxKind.EqualsEqualsEqualsToken || op === SyntaxKind.EqualsEqualsToken) {
          const left = unwrap(node.left);
          const right = unwrap(node.right);
          const leftName = left.kind === SyntaxKind.Identifier ? left.text : null;
          const rightName = right.kind === SyntaxKind.Identifier ? right.text : null;
          if (leftName === "pageKind") {
            const value = nameOf(right);
            if (value === null) this.fail(entry, node, "unrecognized pageKind comparison");
            sawPageKind = true;
            values.push(value);
            return;
          }
          if (rightName === "pageKind") {
            const value = nameOf(left);
            if (value === null) this.fail(entry, node, "unrecognized pageKind comparison");
            sawPageKind = true;
            values.push(value);
            return;
          }
        }
      }
      if (node.kind === SyntaxKind.Identifier && node.text === "pageKind") sawPageKind = true;
      node.forEachChild(walk);
    };
    walk(condition);
    if (sawPageKind && values.length === 0) {
      this.fail(entry, condition, "unrecognized pageKind comparison");
    }
    return values;
  }

  exposeCall(call, entry) {
    const callee = unwrap(call.expression);
    if (
      (callee.kind !== SyntaxKind.PropertyAccessExpression &&
        callee.kind !== SyntaxKind.ElementAccessExpression) ||
      !callee.expression ||
      callee.expression.kind !== SyntaxKind.Identifier ||
      callee.expression.text !== "contextBridge" ||
      this.memberName(callee) !== "exposeInMainWorld"
    ) {
      this.fail(entry, call, "unrecognized exposeInMainWorld call");
    }
    if (call.arguments.length !== 2) {
      this.fail(entry, call, "exposeInMainWorld must receive a name and a bridge object");
    }
    const bridge = nameOf(unwrap(call.arguments[0]));
    if (bridge === null) {
      this.fail(entry, call.arguments[0], "bridge name is not a static string");
    }
    const object = unwrap(call.arguments[1]);
    if (object.kind !== SyntaxKind.ObjectLiteralExpression) {
      this.fail(entry, call.arguments[1], "bridge value is not an object literal");
    }
    const keys = [];
    for (const property of object.properties) {
      if (property.kind === SyntaxKind.SpreadAssignment) {
        this.fail(entry, property, "bridge object uses spread; its keys cannot be checked");
      }
      if (
        property.kind === SyntaxKind.PropertyAssignment ||
        property.kind === SyntaxKind.ShorthandPropertyAssignment
      ) {
        const key = nameOf(property.name);
        if (key === null) {
          this.fail(entry, property, "bridge key is not an identifier or string literal");
        }
        keys.push(key);
        continue;
      }
      this.fail(
        entry,
        property,
        `unsupported bridge property syntax (${SyntaxKind[property.kind] ?? property.kind})`,
      );
    }
    return [bridge, keys.sort()];
  }

  /** Every refusal/warning code the desktop shell can emit. */
  bridgeCodesFromSource(fileName, text) {
    const entry = this.parseText(fileName, text);
    return new CodeResolver(this, entry).scan();
  }

  bridgeCodes(filePath) {
    return new CodeResolver(this, this.parseFile(filePath)).scan();
  }
}

// Collects bridge refusal/warning codes from AST positions that can reach the
// page: `code` beside `ok: false` (including results whose `ok` comes from a
// spread), `warningCode` properties/assignments, and `code` shorthand resolved
// through its enclosing helper's call sites. Dynamic values are followed
// through local variables, local functions, helper returns, and `require()`d
// modules; anything left unresolved throws instead of being ignored.
class CodeResolver {
  constructor(contract, entry) {
    this.contract = contract;
    this.entry = entry;
    this.visiting = new Set();
  }

  fail(node, message) {
    this.contract.fail(this.entry, node, message);
  }

  scan() {
    const codes = new Set();
    const walk = (node) => {
      if (node.kind === SyntaxKind.ObjectLiteralExpression) {
        if (!this.isObjectAssignArgument(node)) this.scanObject(node, codes);
      }
      if (node.kind === SyntaxKind.CallExpression) {
        if (this.isObjectAssignCall(node)) {
          this.scanObjectAssign(node, codes);
        } else if (this.contract.memberName(node.expression) === "assign") {
          this.fail(node, "unrecognized assign call; only Object.assign is supported");
        }
      }
      if (
        (node.kind === SyntaxKind.PropertyAccessExpression ||
          node.kind === SyntaxKind.ElementAccessExpression) &&
        node.expression &&
        node.expression.kind === SyntaxKind.Identifier &&
        node.expression.text === "Object"
      ) {
        const name = this.contract.memberName(node);
        if (name === "assign") {
          const parent = node.parent;
          const callee =
            parent && parent.kind === SyntaxKind.CallExpression ? unwrap(parent.expression) : null;
          if (
            !callee ||
            callee.kind !== node.kind ||
            callee.getStart(this.entry.root) !== node.getStart(this.entry.root)
          ) {
            this.fail(node, "Object.assign alias is not supported");
          }
        } else if (name === null) {
          this.fail(node, "computed Object member access cannot be checked");
        }
      }
      if (
        node.kind === SyntaxKind.VariableDeclaration &&
        node.initializer &&
        node.name &&
        node.name.kind === SyntaxKind.ObjectBindingPattern
      ) {
        const initializer = unwrap(node.initializer);
        if (initializer.kind === SyntaxKind.Identifier && initializer.text === "Object") {
          for (const element of node.name.elements) {
            if (
              (element.propertyName && nameOf(element.propertyName) === "assign") ||
              (element.name && nameOf(element.name) === "assign")
            ) {
              this.fail(element, "Object.assign destructuring alias is not supported");
            }
          }
        }
      }
      if (
        node.kind === SyntaxKind.BinaryExpression &&
        node.operatorToken &&
        node.operatorToken.kind === SyntaxKind.EqualsToken &&
        node.left &&
        node.left.kind === SyntaxKind.Identifier &&
        node.left.text === "warningCode"
      ) {
        const ctx = { scopeNode: enclosingFunction(node) ?? this.entry.root };
        for (const value of this.resolve(node.right, ctx, "code")) codes.add(value);
      }
      node.forEachChild(walk);
    };
    walk(this.entry.root);
    return codes;
  }

  isObjectAssignCall(call) {
    const callee = unwrap(call.expression);
    return (
      (callee.kind === SyntaxKind.PropertyAccessExpression ||
        callee.kind === SyntaxKind.ElementAccessExpression) &&
      callee.expression &&
      callee.expression.kind === SyntaxKind.Identifier &&
      callee.expression.text === "Object" &&
      this.contract.memberName(callee) === "assign"
    );
  }

  isObjectAssignArgument(object) {
    let current = object;
    while (current.parent && UNWRAP_KINDS.has(current.parent.kind)) current = current.parent;
    const call = current.parent;
    if (!call || call.kind !== SyntaxKind.CallExpression || !this.isObjectAssignCall(call)) {
      return false;
    }
    const start = object.getStart(this.entry.root);
    return call.arguments.some((argument) => {
      const candidate = unwrap(argument);
      return (
        candidate &&
        candidate.kind === SyntaxKind.ObjectLiteralExpression &&
        candidate.getStart(this.entry.root) === start
      );
    });
  }

  scanObjectAssign(call, codes) {
    const args = call.arguments.map((argument) => unwrap(argument));
    const hasBridgeResult = args.some((argument) => this.objectAssignHasBridgeShape(argument));
    if (!hasBridgeResult) return;

    let ok = null;
    let okNode = null;
    let codeValues = null;
    for (const argument of args) {
      if (argument.kind !== SyntaxKind.ObjectLiteralExpression) {
        if (argument.kind === SyntaxKind.CallExpression && this.isObjectAssignCall(argument)) {
          this.fail(argument, "nested Object.assign cannot be checked");
        }
        this.fail(argument, "Object.assign merges a bridge result with an unresolved argument");
      }
      const props = argument.properties;
      let okProp = null;
      let codeProp = null;
      let warningProp = null;
      props.forEach((property) => {
        if (property.kind === SyntaxKind.SpreadAssignment) {
          this.fail(property, "Object.assign bridge result uses spread");
        }
        if (property.name && property.name.kind === SyntaxKind.ComputedPropertyName) {
          this.fail(property, "computed property name in an Object.assign bridge result");
        }
        const key = property.name ? nameOf(property.name) : null;
        if (key === "ok") okProp = property;
        if (key === "code") codeProp = property;
        if (key === "warningCode") warningProp = property;
        if (
          (property.kind === SyntaxKind.MethodDeclaration ||
            property.kind === SyntaxKind.GetAccessor ||
            property.kind === SyntaxKind.SetAccessor) &&
          (key === "code" || key === "warningCode")
        ) {
          this.fail(property, "method named code/warningCode");
        }
      });
      const ctx = { scopeNode: enclosingFunction(argument) ?? this.entry.root };
      if (warningProp) {
        for (const value of this.resolveProperty(warningProp, ctx)) codes.add(value);
      }
      if (okProp) {
        const okValue =
          okProp.kind === SyntaxKind.PropertyAssignment ? unwrap(okProp.initializer) : null;
        if (okValue && okValue.kind === SyntaxKind.FalseKeyword) ok = false;
        else if (okValue && okValue.kind === SyntaxKind.TrueKeyword) ok = true;
        else ok = "unknown";
        okNode = okProp;
      }
      if (codeProp) codeValues = this.resolveProperty(codeProp, ctx);
    }
    if (ok === "unknown") {
      if (codeValues !== null) {
        this.fail(okNode, "Object.assign bridge result has a dynamic `ok` with a code");
      }
      return;
    }
    if (ok === false && codeValues !== null) {
      for (const value of codeValues) codes.add(value);
    }
  }

  objectAssignHasBridgeShape(argument) {
    const node = unwrap(argument);
    if (node.kind === SyntaxKind.SpreadElement) return true;
    if (node.kind === SyntaxKind.ObjectLiteralExpression) {
      return node.properties.some((property) => {
        if (property.name && property.name.kind === SyntaxKind.ComputedPropertyName) return true;
        const key = property.name ? nameOf(property.name) : null;
        return key === "ok" || key === "warningCode";
      });
    }
    if (node.kind === SyntaxKind.CallExpression && this.isObjectAssignCall(node)) {
      return node.arguments.some((arg) => this.objectAssignHasBridgeShape(arg));
    }
    return false;
  }

  scanObject(object, codes) {
    const props = object.properties;
    let codeProp = null;
    let okProp = null;
    let warningProp = null;
    let lastSpread = -1;
    let codeIndex = -1;
    const hasBridgeKey = props.some((prop) => {
      const key = prop.name ? nameOf(prop.name) : null;
      return key === "code" || key === "warningCode" || key === "ok";
    });
    props.forEach((prop, index) => {
      if (prop.kind === SyntaxKind.SpreadAssignment) lastSpread = index;
      if (prop.name && prop.name.kind === SyntaxKind.ComputedPropertyName && hasBridgeKey) {
        this.fail(prop, "computed property name in a bridge result object");
      }
      const key = prop.name ? nameOf(prop.name) : null;
      if (key === "ok") okProp = prop;
      if (key === "code") {
        codeProp = prop;
        codeIndex = index;
      }
      if (key === "warningCode") warningProp = prop;
      if (
        (prop.kind === SyntaxKind.MethodDeclaration ||
          prop.kind === SyntaxKind.GetAccessor ||
          prop.kind === SyntaxKind.SetAccessor) &&
        (key === "code" || key === "warningCode")
      ) {
        this.fail(prop, "method named code/warningCode");
      }
    });
    const ctx = { scopeNode: enclosingFunction(object) ?? this.entry.root };
    if (warningProp) {
      for (const value of this.resolveProperty(warningProp, ctx)) codes.add(value);
    }
    if (okProp && codeProp) {
      const okValue =
        okProp.kind === SyntaxKind.PropertyAssignment ? unwrap(okProp.initializer) : null;
      const isFalse = okValue && okValue.kind === SyntaxKind.FalseKeyword;
      const isTrue = okValue && okValue.kind === SyntaxKind.TrueKeyword;
      if (!isFalse && !isTrue) {
        this.fail(okProp, "bridge result has a dynamic `ok` with a code");
      }
      if (isFalse) {
        if (lastSpread > codeIndex && this.objectCouldCarryCode(object, ctx)) {
          this.fail(object, "spread after `code` could override it");
        }
        for (const value of this.resolveProperty(codeProp, ctx)) codes.add(value);
      }
    } else if (okProp && !codeProp) {
      const okValue =
        okProp.kind === SyntaxKind.PropertyAssignment ? unwrap(okProp.initializer) : null;
      if (
        okValue &&
        okValue.kind === SyntaxKind.FalseKeyword &&
        this.objectCouldCarryCode(object, ctx)
      ) {
        this.fail(object, "spread could supply a bridge code to an `ok: false` result");
      }
    }
    if (!okProp && codeProp && lastSpread >= 0) {
      // A spread can supply `ok: false` even when the object literal does not
      // spell it out (for example `{ ...result, code: "pairing.open_failed" }`).
      if (lastSpread > codeIndex && this.objectCouldCarryCode(object, ctx)) {
        this.fail(object, "spread after `code` could override it");
      }
      for (const value of this.resolveProperty(codeProp, ctx)) codes.add(value);
    }
  }

  objectCouldCarryCode(object, ctx) {
    let hasCode = false;
    let lastSpread = -1;
    let codeIndex = -1;
    object.properties.forEach((prop, index) => {
      if (prop.kind === SyntaxKind.SpreadAssignment) lastSpread = index;
      if (prop.name && prop.name.kind === SyntaxKind.ComputedPropertyName) {
        this.fail(prop, "computed property name in a bridge code object");
      }
      if (prop.name && nameOf(prop.name) === "code") {
        hasCode = true;
        codeIndex = index;
      }
      if (
        (prop.kind === SyntaxKind.MethodDeclaration ||
          prop.kind === SyntaxKind.GetAccessor ||
          prop.kind === SyntaxKind.SetAccessor) &&
        prop.name &&
        (nameOf(prop.name) === "code" || nameOf(prop.name) === "warningCode")
      ) {
        this.fail(prop, "method named code/warningCode");
      }
    });
    if (hasCode) {
      if (lastSpread > codeIndex) {
        for (const prop of object.properties.slice(lastSpread)) {
          if (
            prop.kind === SyntaxKind.SpreadAssignment &&
            this.spreadCanSupplyCode(prop.expression, ctx)
          ) {
            return true;
          }
        }
      }
      return false;
    }
    for (const prop of object.properties) {
      if (
        prop.kind === SyntaxKind.SpreadAssignment &&
        this.spreadCanSupplyCode(prop.expression, ctx)
      ) {
        return true;
      }
    }
    return false;
  }

  spreadCanSupplyCode(expr, ctx) {
    const node = unwrap(expr);
    if (node.kind === SyntaxKind.ObjectLiteralExpression)
      return this.objectCouldCarryCode(node, ctx);
    if (node.kind === SyntaxKind.ConditionalExpression) {
      return (
        this.spreadCanSupplyCode(node.whenTrue, ctx) ||
        this.spreadCanSupplyCode(node.whenFalse, ctx)
      );
    }
    if (node.kind === SyntaxKind.Identifier) {
      const scope = this.findDeclarationScope(node, node.text);
      if (!scope) this.fail(node, `cannot resolve spread ${node.text}`);
      let found = false;
      let can = false;
      const walk = (current) => {
        if (can) return;
        if (isFunctionLike(current) && current !== scope && declaresName(current, node.text))
          return;
        if (
          current.kind === SyntaxKind.VariableDeclaration &&
          current.name &&
          current.name.kind === SyntaxKind.Identifier &&
          current.name.text === node.text
        ) {
          found = true;
          if (current.initializer && this.spreadCanSupplyCode(current.initializer, ctx)) can = true;
        }
        current.forEachChild(walk);
      };
      walk(scopeBody(scope));
      if (!found) this.fail(node, `cannot resolve spread ${node.text}`);
      return can;
    }
    this.fail(node, "spread expression cannot be checked for a bridge code");
    return true;
  }

  resolveProperty(prop, ctx) {
    if (prop.kind === SyntaxKind.PropertyAssignment) {
      return this.resolve(prop.initializer, ctx, "code");
    }
    if (prop.kind === SyntaxKind.ShorthandPropertyAssignment) {
      return this.resolve(prop.name, ctx, "code");
    }
    this.fail(prop, "unsupported `code`/`warningCode` property syntax");
    return new Set();
  }

  resolve(expr, ctx, mode) {
    const node = unwrap(expr);
    if (!node) this.fail(expr, "empty bridge code expression");
    const key = `${node.getStart(this.entry.root)}:${mode}`;
    if (this.visiting.has(key)) this.fail(node, "cyclic bridge code resolution");
    this.visiting.add(key);
    try {
      return this.resolveInner(node, ctx, mode);
    } finally {
      this.visiting.delete(key);
    }
  }

  resolveInner(node, ctx, mode) {
    switch (node.kind) {
      case SyntaxKind.StringLiteral:
      case SyntaxKind.NoSubstitutionTemplateLiteral:
        return new Set([node.text]);
      case SyntaxKind.TemplateExpression:
        this.fail(node, "bridge code uses a template literal with interpolation");
        break;
      case SyntaxKind.NullKeyword:
        return new Set();
      case SyntaxKind.Identifier:
        if (node.text === "undefined") return new Set();
        return this.resolveIdentifier(node.text, node, mode);
      case SyntaxKind.ConditionalExpression: {
        const values = this.resolve(node.whenTrue, ctx, mode);
        for (const value of this.resolve(node.whenFalse, ctx, mode)) values.add(value);
        return values;
      }
      case SyntaxKind.BinaryExpression: {
        const op = node.operatorToken?.kind;
        if (
          op === SyntaxKind.BarBarToken ||
          op === SyntaxKind.QuestionQuestionToken ||
          op === SyntaxKind.AmpersandAmpersandToken
        ) {
          const values = this.resolve(node.left, ctx, mode);
          for (const value of this.resolve(node.right, ctx, mode)) values.add(value);
          return values;
        }
        this.fail(node, "bridge code uses an unsupported binary expression");
        break;
      }
      case SyntaxKind.CallExpression:
        return this.resolveCall(node);
      case SyntaxKind.PropertyAccessExpression:
        if (node.name && node.name.text === "code") {
          return this.resolveBaseCode(node.expression, ctx);
        }
        this.fail(node, "bridge code uses an unsupported property access");
        break;
      case SyntaxKind.ObjectLiteralExpression:
        if (mode === "return") return this.resolveReturnedObject(node, ctx);
        this.fail(node, "bridge code is an object literal");
        break;
      default:
        this.fail(
          node,
          `bridge code uses unsupported syntax (${SyntaxKind[node.kind] ?? node.kind})`,
        );
    }
    return new Set();
  }

  resolveBaseCode(base, ctx) {
    const node = unwrap(base);
    if (node.kind === SyntaxKind.Identifier) {
      return this.resolveIdentifier(node.text, node, "return");
    }
    if (node.kind === SyntaxKind.CallExpression) {
      return this.resolveCall(node);
    }
    if (
      node.kind === SyntaxKind.PropertyAccessExpression &&
      node.name &&
      node.name.text === "code"
    ) {
      return this.resolveBaseCode(node.expression, ctx);
    }
    this.fail(node, "bridge code reads `.code` from an unsupported expression");
    return new Set();
  }

  resolveCall(call) {
    const callee = unwrap(call.expression);
    if (callee.kind === SyntaxKind.Identifier) {
      const fn = this.findLocalFunction(callee.text);
      if (!fn) this.fail(call, `cannot resolve bridge code function ${callee.text}`);
      return this.resolveFunctionReturns(fn);
    }
    if (callee.kind === SyntaxKind.PropertyAccessExpression && callee.name && callee.name.text) {
      const moduleEntry = this.resolveRequireModule(callee.expression);
      const fn = this.findFunctionInModule(moduleEntry, callee.name.text);
      if (!fn) {
        this.contract.fail(moduleEntry, moduleEntry.root, `cannot resolve ${callee.name.text}`);
      }
      return this.resolveFunctionReturns(fn, moduleEntry);
    }
    this.fail(call, "bridge code calls an unsupported expression");
    return new Set();
  }

  findLocalFunction(name) {
    const matches = [];
    const walk = (node) => {
      if (node.kind === SyntaxKind.FunctionDeclaration && node.name && node.name.text === name) {
        matches.push(node);
      }
      node.forEachChild(walk);
    };
    walk(this.entry.root);
    if (matches.length === 1) return matches[0];
    if (matches.length > 1) this.fail(this.entry.root, `ambiguous local function ${name}`);
    return null;
  }

  findFunctionInModule(entry, name) {
    const matches = [];
    const walk = (node) => {
      if (node.kind === SyntaxKind.FunctionDeclaration && node.name && node.name.text === name) {
        matches.push(node);
      }
      node.forEachChild(walk);
    };
    walk(entry.root);
    if (matches.length === 1) return matches[0];
    if (matches.length > 1) this.contract.fail(entry, entry.root, `ambiguous function ${name}`);
    return null;
  }

  resolveRequireModule(base) {
    const node = unwrap(base);
    if (node.kind !== SyntaxKind.Identifier) this.fail(node, "cannot resolve imported module");
    const scope = this.findDeclarationScope(node, node.text);
    if (!scope) this.fail(node, `cannot resolve module binding ${node.text}`);
    let spec = null;
    const walk = (current) => {
      if (spec !== null) return;
      if (isFunctionLike(current)) return;
      if (
        current.kind === SyntaxKind.VariableDeclaration &&
        current.name &&
        current.name.kind === SyntaxKind.Identifier &&
        current.name.text === node.text &&
        current.initializer
      ) {
        const init = unwrap(current.initializer);
        if (
          init.kind === SyntaxKind.CallExpression &&
          init.expression &&
          init.expression.kind === SyntaxKind.Identifier &&
          init.expression.text === "require" &&
          init.arguments.length === 1
        ) {
          const arg = unwrap(init.arguments[0]);
          if (arg.kind === SyntaxKind.StringLiteral) spec = arg.text;
        }
      }
      current.forEachChild(walk);
    };
    walk(scopeBody(scope));
    if (spec === null) this.fail(node, `module binding ${node.text} is not a require()`);
    let resolved = path.resolve(path.dirname(this.entry.filePath), spec);
    if (!fs.existsSync(resolved) && fs.existsSync(`${resolved}.js`)) resolved = `${resolved}.js`;
    if (!fs.existsSync(resolved)) this.fail(node, `cannot read module ${spec}`);
    return this.contract.parseFile(resolved);
  }

  resolveFunctionReturns(fn, entry = this.entry) {
    const previous = this.entry;
    this.entry = entry;
    try {
      return this.resolveFunctionReturnsIn(fn);
    } finally {
      this.entry = previous;
    }
  }

  resolveFunctionReturnsIn(fn) {
    const values = new Set();
    const ctx = { scopeNode: fn };
    const walk = (node) => {
      if (isFunctionLike(node) && node !== fn) return;
      if (node.kind === SyntaxKind.ReturnStatement) {
        if (node.expression) {
          for (const value of this.resolve(node.expression, ctx, "return")) values.add(value);
        }
        return;
      }
      node.forEachChild(walk);
    };
    if (fn.body) {
      if (isFunctionLike(fn.body)) {
        for (const value of this.resolve(fn.body, ctx, "return")) values.add(value);
      } else {
        walk(fn.body);
      }
    }
    return values;
  }

  resolveReturnedObject(object, ctx) {
    const props = object.properties;
    let codeProp = null;
    let lastSpread = -1;
    let codeIndex = -1;
    props.forEach((prop, index) => {
      if (prop.kind === SyntaxKind.SpreadAssignment) lastSpread = index;
      if (prop.name && prop.name.kind === SyntaxKind.ComputedPropertyName) {
        this.fail(prop, "computed property name in a bridge code object");
      }
      if (prop.name && nameOf(prop.name) === "code") {
        if (codeProp) this.fail(prop, "duplicate code property");
        codeProp = prop;
        codeIndex = index;
      }
      if (
        prop.kind === SyntaxKind.MethodDeclaration ||
        prop.kind === SyntaxKind.GetAccessor ||
        prop.kind === SyntaxKind.SetAccessor
      ) {
        this.fail(prop, "unsupported method property in a bridge code object");
      }
    });
    if (!codeProp) {
      if (this.objectCouldCarryCode(object, ctx))
        this.fail(object, "spread could supply a bridge code");
      return new Set();
    }
    if (lastSpread > codeIndex && this.objectCouldCarryCode(object, ctx)) {
      this.fail(object, "spread after `code` could override it");
    }
    return this.resolveProperty(codeProp, ctx);
  }

  resolveIdentifier(name, useNode, mode) {
    const scope = this.findDeclarationScope(useNode, name);
    if (!scope) this.fail(useNode, `cannot resolve bridge code identifier ${name}`);
    return this.resolveBindings(name, scope, mode);
  }

  findDeclarationScope(useNode, name) {
    let current = useNode.parent;
    while (current) {
      if (isFunctionLike(current)) {
        if (declaresName(current, name)) return current;
      } else if (current.kind === SyntaxKind.SourceFile) {
        let found = false;
        const walk = (node) => {
          if (found) return;
          if (isFunctionLike(node)) return;
          if (
            node.kind === SyntaxKind.VariableDeclaration &&
            node.name &&
            node.name.kind === SyntaxKind.Identifier &&
            node.name.text === name
          ) {
            found = true;
            return;
          }
          node.forEachChild(walk);
        };
        current.forEachChild(walk);
        if (found) return current;
      }
      current = current.parent;
    }
    return null;
  }

  resolveBindings(name, scope, mode) {
    const values = new Set();
    let found = false;
    if (isFunctionLike(scope) && scope.parameters) {
      const index = scope.parameters.findIndex(
        (param) =>
          param.name && param.name.kind === SyntaxKind.Identifier && param.name.text === name,
      );
      if (index >= 0) {
        found = true;
        if (!scope.name || scope.name.kind !== SyntaxKind.Identifier) {
          this.fail(scope, `cannot resolve parameter ${name} of an anonymous function`);
        }
        const fnName = scope.name.text;
        const calls = [];
        const walk = (node) => {
          if (
            node.kind === SyntaxKind.CallExpression &&
            node.expression &&
            node.expression.kind === SyntaxKind.Identifier &&
            node.expression.text === fnName
          ) {
            calls.push(node);
          }
          node.forEachChild(walk);
        };
        walk(this.entry.root);
        if (calls.length === 0) this.fail(scope, `cannot resolve parameter ${name} of ${fnName}`);
        for (const call of calls) {
          const arg = call.arguments[index];
          if (!arg) this.fail(call, `call to ${fnName} misses argument ${index}`);
          for (const value of this.resolve(
            arg,
            { scopeNode: enclosingFunction(call) ?? this.entry.root },
            mode,
          )) {
            values.add(value);
          }
        }
      }
    }
    const body = scopeBody(scope);
    const walk = (node) => {
      if (node !== body && isFunctionLike(node) && declaresName(node, name)) return;
      if (
        node.kind === SyntaxKind.VariableDeclaration &&
        node.name &&
        node.name.kind === SyntaxKind.Identifier &&
        node.name.text === name
      ) {
        found = true;
        if (node.initializer) {
          for (const value of this.resolve(node.initializer, { scopeNode: scope }, mode)) {
            values.add(value);
          }
        }
      }
      if (
        node.kind === SyntaxKind.BinaryExpression &&
        node.operatorToken &&
        node.operatorToken.kind === SyntaxKind.EqualsToken &&
        node.left &&
        node.left.kind === SyntaxKind.Identifier &&
        node.left.text === name
      ) {
        found = true;
        for (const value of this.resolve(node.right, { scopeNode: scope }, mode)) {
          values.add(value);
        }
      }
      node.forEachChild(walk);
    };
    walk(body);
    if (!found) this.fail(scope, `no binding for bridge code identifier ${name}`);
    return values;
  }
}

module.exports = { BridgeContract, ContractSyntaxError };
