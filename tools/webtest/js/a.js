import def, {b, late as l2} from "./b.js";
import * as all from './sub/c.js';
import {mapped} from "mapped";
export const got = [def, b, l2(), all.c, mapped, import.meta.url.endsWith("/js/a.js")].join();
window.moduleResult = got;
window.dyn = import("./dyn.js").then(m => m.value);
document.addEventListener("DOMContentLoaded", () => { window.moduleDCL = true; });
