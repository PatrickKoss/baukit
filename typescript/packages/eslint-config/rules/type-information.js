/** The type checker and `typeOf(node)` for a rule that needs types. */
export function typeInformation(context, rule) {
  const services = context.sourceCode.parserServices;
  if (services?.program == null) {
    throw new Error(`baukit/${rule} needs type information (parserOptions.projectService).`);
  }
  const checker = services.program.getTypeChecker();
  const toTs = (node) => services.esTreeNodeToTSNodeMap.get(node);
  return {
    checker,
    program: services.program,
    typeOf: (node) => checker.getTypeAtLocation(toTs(node)),
    declarationsOf: (node) => checker.getSymbolAtLocation(toTs(node))?.declarations ?? [],
  };
}
