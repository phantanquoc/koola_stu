import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";

// Tauri mở cửa sổ vào devUrl này khi chạy `npm run tauri dev`.
export default defineConfig({
  plugins: [react()],
  clearScreen: false,
  server: { port: 1420, strictPort: true },
  build: { target: "es2022" },
});
