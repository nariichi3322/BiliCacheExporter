import { createApp } from 'vue'
import App from './App.vue'
import './style.css'

// WebView2 reloads the page on these keys, which would drop the running operation's progress and results.
window.addEventListener('keydown', e => {
  if (e.key === 'F5' || e.key === 'BrowserRefresh' || (e.ctrlKey && e.key.toLowerCase() === 'r')) e.preventDefault()
})

createApp(App).mount('#app')
