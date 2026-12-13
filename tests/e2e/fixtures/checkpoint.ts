import ts from 'typescript';

// Replace a token without rounding the Rust u128 timestamps elsewhere.
export function replaceField(text: string, keys: string[], value: unknown): string {
  const source = ts.parseJsonText('checkpoint.json', text);
  const statement = source.statements[0];
  if (!ts.isExpressionStatement(statement)) throw new Error('Expected a JSON object');
  let node: ts.Expression = statement.expression;
  for (const key of keys) {
    if (!ts.isObjectLiteralExpression(node)) throw new Error('Missing object at ' + key);
    const property = node.properties.find(p => ts.isPropertyAssignment(p) && ts.isStringLiteral(p.name) && p.name.text === key);
    if (!property || !ts.isPropertyAssignment(property)) throw new Error('Missing field ' + key);
    node = property.initializer;
  }
  return text.slice(0, node.getStart(source)) + JSON.stringify(value) + text.slice(node.end);
}
