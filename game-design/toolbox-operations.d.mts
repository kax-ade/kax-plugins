export const generationOperations: Record<string, [string,string]>;
export const toolboxOperations: string[][];
export function operationKind(operation:string):string;
export function generationFields(input:Record<string,unknown>):Record<string,unknown>;
