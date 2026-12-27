import { applyLanguage, readLanguage } from "../../ui/i18n";
import { createRoot } from "react-dom/client";
import App from "./App";
import "./style.css";

applyLanguage(readLanguage());
createRoot(document.getElementById("root")!).render(<App />);
