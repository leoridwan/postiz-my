/** @type {import('tailwindcss').Config} */
module.exports = {
  darkMode: 'class',
  content: ['./index.html', './src/**/*.{ts,tsx}'],
  theme: {
    extend: {
      fontFamily: {
        sans: ['"Plus Jakarta Sans"', 'ui-sans-serif', 'system-ui', '-apple-system', 'BlinkMacSystemFont', 'sans-serif'],
      },
      colors: {
        canvas: 'var(--bg-canvas)',
        panel: 'var(--bg-panel)',
        elevated: 'var(--bg-elevated)',
        hover: 'var(--bg-hover)',
        hairline: 'var(--border-hairline)',
        subtle: 'var(--border-subtle)',
        fg: 'var(--text-primary)',
        muted: 'var(--text-muted)',
        brand: {
          DEFAULT: '#612bd3',
          hover: '#5322ba',
          soft: 'var(--brand-soft)',
          softText: 'var(--brand-soft-text)',
        },
        ai: {
          DEFAULT: '#d82d7e',
          hover: '#c0236e',
        },
        chart: {
          blue: '#338ced',
          orange: '#e76624',
          teal: '#00a888',
          amber: '#d28e05',
          pink: '#e24d8b',
          green: '#0aac23',
        },
      },
      borderRadius: {
        shell: '12px',
        modal: '20px',
      },
    },
  },
  plugins: [],
};
