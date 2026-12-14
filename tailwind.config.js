/** @type {import('tailwindcss').Config} */
export default {
  darkMode: "class",
  content: ["./index.html", "./src/**/*.{js,ts,jsx,tsx}"],
  theme: {
    extend: {
      colors: {
        desk: {
          bg: "#0b0d12",
          surface: "#121620",
          panel: "#171c28",
          border: "#252c3d",
          accent: "#6366f1",
          accentHover: "#4f46e5",
        },
      },
    },
  },
  plugins: [],
};
