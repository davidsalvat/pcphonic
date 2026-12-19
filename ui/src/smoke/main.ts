import "../styles/load";
import { mount } from "svelte";
import FigureSmoke from "./FigureSmoke.svelte";
import Smoke from "./Smoke.svelte";

const figureOnly = new URLSearchParams(location.search).has("figure");
mount(figureOnly ? FigureSmoke : Smoke, { target: document.getElementById("app")! });
