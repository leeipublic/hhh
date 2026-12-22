import { generate } from "../../scripts/locales/build.mjs";

// Keep the same catalog for direct Vite runs, packaged builds and both dev modes.
generate();
export default {};
