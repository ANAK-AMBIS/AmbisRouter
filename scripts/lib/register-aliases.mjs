// Mendaftarkan loader alias sebelum modul utama jalan:
//   node --import ./scripts/lib/register-aliases.mjs scripts/golden.mjs
import { register } from "node:module";
import { pathToFileURL } from "node:url";

register("./alias-loader.mjs", pathToFileURL(`${import.meta.dirname}/`));
