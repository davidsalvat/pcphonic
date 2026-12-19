import "@fontsource/onest/latin-400.css";
import "@fontsource/onest/latin-ext-400.css";
import "@fontsource/onest/latin-500.css";
import "@fontsource/onest/latin-ext-500.css";
import "@fontsource/onest/latin-600.css";
import "@fontsource/onest/latin-ext-600.css";
import "@fontsource/onest/latin-700.css";
import "@fontsource/onest/latin-ext-700.css";
import "./styles/tokens.css";
import "./styles/base.css";
import { mount } from "svelte";
import App from "./App.svelte";

mount(App, { target: document.getElementById("app")! });
