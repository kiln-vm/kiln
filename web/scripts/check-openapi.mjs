// Validates api/openapi.json against the OpenAPI 3.1 specification
// (the official JSON Schema plus the spec's own rules, such as unique
// operation IDs and resolvable $refs). Run by CI: `npm run check:openapi`.
import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { validate } from '@readme/openapi-parser';

const file = fileURLToPath(new URL('../../api/openapi.json', import.meta.url));
const result = await validate(JSON.parse(readFileSync(file, 'utf8')));
if (result.valid) {
  console.log(`${file}: valid OpenAPI`);
  if (result.warnings?.length) console.log(result.warnings);
} else {
  console.error(`${file}: not valid OpenAPI`);
  console.error(JSON.stringify(result.errors, null, 2));
  process.exit(1);
}
