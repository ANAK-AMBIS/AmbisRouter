# Logo provider

Logo tampil di kartu halaman Providers dan di judul halaman detail provider. Filenya ada di `web/static/providers/`, sedangkan pemetaan id provider ke file ada di `web/src/lib/logos.ts`. Provider tanpa logo, atau yang file logonya gagal dimuat, tampil dengan dua huruf inisial.

## Tampilan per tema

- Pelat logo memakai `--surface-2`, jadi arang di tema gelap dan krem di tema terang.
- Logo satu warna (daftar `MONO`) ditampilkan lewat CSS mask dengan warna `--text`: terang di tema gelap, gelap di tema terang.
- Ikon aplikasi yang sudah punya latar sendiri (daftar `TILE`) mengisi penuh pelat.
- Beberapa logo berwarna kehilangan kontras di salah satu tema. Daftar `PLATE` mengunci pelatnya ke krem (logo gelap: AWS, Kimi, Voyage, Fireworks, Gemini CLI, LLM7) atau ke arang (logo pucat: Featherless, Nano Banana, NibieRouter).
- Logo baru yang hitam polos masuk `MONO`; cek logo berwarna baru di kedua tema sebelum di-commit.

Logo adalah merek dagang pemiliknya masing-masing dan dipakai hanya untuk menandai provider.

## Sumber dan lisensi

- **LobeHub Icons**: paket npm `@lobehub/icons-static-svg` 1.107.0, lisensi MIT. Dipakai versi `-color` kalau tersedia.
- **Simple Icons**: paket npm `simple-icons` 16.40.0, lisensi CC0-1.0. Diwarnai dengan hex merek dari data paket tersebut.
- **Website resmi**: favicon atau ikon aplikasi dari website provider, diunduh Desember 2026. PNG diperkecil ke maksimal 128 px.

## Provider tanpa logo (tetap inisial)

`local-device` (Local Device), `playht` (PlayHT), `tortoise` (Tortoise TTS), `bluesminds` (BluesMinds), `selfhosted-stt` (Self-hosted STT), `selfhosted-tts` (Self-hosted TTS), `selfhosted-embedding` (Self-hosted Embedding), `v1m` (v1m (System One)), `veoaifree-web` (Veo AI Free Web), `uc-web` (UC Web)

Self-hosted, local, dan Tortoise memang tidak punya merek. Website PlayHT, v1m, dan UC Web tidak bisa diakses saat diunduh, BluesMinds tidak menyediakan ikon, dan Veo AI Free Web tidak punya base URL di katalog.

## Menambah atau mengganti logo

1. Taruh file `.svg` (lebih disukai) atau `.png` maksimal 128 px di `web/static/providers/`. Untuk SVG, hapus atribut `width`/`height` di tag `<svg>` dan pastikan tidak ada `<script>` atau URL eksternal.
2. Tambahkan baris `"<id-provider>": "<file>"` di `web/src/lib/logos.ts`. Beberapa id boleh memakai file yang sama.

## Daftar lengkap

| Id | Nama | File | Sumber |
|---|---|---|---|
| `alicode-intl` | Alibaba Coding | `alibabacloud.svg` | LobeHub Icons `alibabacloud-color` |
| `alicode` | Alibaba | `alibabacloud.svg` | LobeHub Icons `alibabacloud-color` |
| `anthropic` | Anthropic | `anthropic.svg` | LobeHub Icons `anthropic` |
| `antigravity` | Antigravity | `antigravity.svg` | LobeHub Icons `antigravity-color` |
| `assemblyai` | AssemblyAI | `assemblyai.svg` | LobeHub Icons `assemblyai-color` |
| `aws-polly` | AWS Polly | `aws.svg` | LobeHub Icons `aws-color` |
| `azure` | Azure OpenAI | `azure.svg` | LobeHub Icons `azure-color` |
| `black-forest-labs` | Black Forest Labs | `bfl.svg` | LobeHub Icons `bfl` |
| `blackbox` | Blackbox AI | `blackbox.png` | Website resmi: https://www.blackbox.ai/apple-icon.png |
| `brave-search` | Brave Search | `brave.svg` | LobeHub Icons `brave-color` |
| `byteplus` | BytePlus ModelArk | `bytedance.svg` | LobeHub Icons `bytedance-color` |
| `cartesia` | Cartesia | `cartesia.svg` | Website resmi: https://www.cartesia.ai/favicon.svg |
| `cerebras` | Cerebras | `cerebras.svg` | LobeHub Icons `cerebras-color` |
| `chutes` | Chutes AI | `chutes.svg` | LobeHub Icons `chutes` |
| `claude` | Claude Code | `claudecode.svg` | LobeHub Icons `claudecode-color` |
| `cline` | Cline | `cline.svg` | LobeHub Icons `cline` |
| `clinepass` | ClinePass | `cline.svg` | LobeHub Icons `cline` |
| `cloudflare-ai` | Cloudflare | `cloudflare.svg` | LobeHub Icons `cloudflare-color` |
| `codebuddy-cn` | CodeBuddy CN | `codebuddy.svg` | LobeHub Icons `codebuddy-color` |
| `codex` | OpenAI Codex | `codex.svg` | LobeHub Icons `codex-color` |
| `cohere` | Cohere | `cohere.svg` | LobeHub Icons `cohere-color` |
| `comfyui` | ComfyUI | `comfyui.svg` | LobeHub Icons `comfyui-color` |
| `commandcode` | Command Code | `commandcode.svg` | LobeHub Icons `commandcode` |
| `coqui` | Coqui TTS | `coqui.svg` | LobeHub Icons `coqui-color` |
| `cursor` | Cursor IDE | `cursor.svg` | LobeHub Icons `cursor` |
| `deepgram` | Deepgram | `deepgram.svg` | Simple Icons `deepgram` |
| `deepseek` | DeepSeek | `deepseek.svg` | LobeHub Icons `deepseek-color` |
| `edge-tts` | Edge TTS | `microsoft.svg` | LobeHub Icons `microsoft-color` |
| `elevenlabs` | ElevenLabs | `elevenlabs.svg` | LobeHub Icons `elevenlabs` |
| `exa` | Exa | `exa.svg` | LobeHub Icons `exa-color` |
| `fal-ai` | Fal.ai | `fal.svg` | LobeHub Icons `fal-color` |
| `featherless` | Featherless | `featherless.svg` | LobeHub Icons `featherless-color` |
| `firecrawl` | Firecrawl | `firecrawl.svg` | LobeHub Icons `firecrawl-color` |
| `fireworks` | Fireworks AI | `fireworks.svg` | LobeHub Icons `fireworks-color` |
| `gemini-cli` | Gemini CLI | `geminicli.svg` | LobeHub Icons `geminicli-color` |
| `gemini` | Gemini | `gemini.svg` | LobeHub Icons `gemini-color` |
| `github` | GitHub Copilot | `githubcopilot.svg` | LobeHub Icons `githubcopilot` |
| `gitlab` | GitLab Duo | `gitlab.svg` | Simple Icons `gitlab` |
| `glm-cn` | GLM (China) | `zhipu.svg` | LobeHub Icons `zhipu-color` |
| `glm` | Zai GLM Coding | `zai.svg` | LobeHub Icons `zai` |
| `google-pse` | Google PSE | `google.svg` | LobeHub Icons `google-color` |
| `google-tts` | Google TTS | `google.svg` | LobeHub Icons `google-color` |
| `grok-cli` | Grok CLI (Grok Build) | `grok.svg` | LobeHub Icons `grok` |
| `grok-web` | Grok Web (Subscription) | `grok.svg` | LobeHub Icons `grok` |
| `groq` | Groq | `groq.svg` | LobeHub Icons `groq` |
| `huggingface` | HuggingFace | `huggingface.svg` | LobeHub Icons `huggingface-color` |
| `hyperbolic` | Hyperbolic | `hyperbolic.svg` | LobeHub Icons `hyperbolic-color` |
| `iflow` | iFlow AI | `iflow.png` | Website resmi: https://img.alicdn.com/imgextra/i4/O1CN01yBfg3x1iNi4YggwIt_!!6000000004401-2-tps-72-72.png |
| `inworld` | Inworld TTS | `inworld.png` | Website resmi: https://inworld.ai/apple-icon.png |
| `jina-ai` | Jina AI | `jina.svg` | LobeHub Icons `jina` |
| `jina-reader` | Jina Reader | `jina.svg` | LobeHub Icons `jina` |
| `kilocode` | Kilo Code | `kilocode.svg` | LobeHub Icons `kilocode` |
| `kimchi` | Kimchi | `kimchi.png` | Website resmi: https://kimchi.dev/favicon.png |
| `kimi` | Kimi | `kimi.svg` | LobeHub Icons `kimi-color` |
| `kiro` | Kiro AI | `kiro.svg` | LobeHub Icons `kiro-color` |
| `linkup` | Linkup | `linkup.png` | Website resmi: https://www.linkup.so/_next/static/immutable/media/favicon.0nnprkm5qsjim.png |
| `mimo-free` | MiMo Code Free | `xiaomimimo.svg` | LobeHub Icons `xiaomimimo` |
| `minimax-cn` | Minimax (China) | `minimax.svg` | LobeHub Icons `minimax-color` |
| `minimax` | Minimax Coding | `minimax.svg` | LobeHub Icons `minimax-color` |
| `mistral` | Mistral | `mistral.svg` | LobeHub Icons `mistral-color` |
| `mmf` | MMF | `xiaomimimo.svg` | LobeHub Icons `xiaomimimo` |
| `nanobanana` | NanoBanana API | `nanobanana.svg` | LobeHub Icons `nanobanana-color` |
| `nebius` | Nebius AI | `nebius.svg` | LobeHub Icons `nebius` |
| `nvidia` | NVIDIA NIM | `nvidia.svg` | LobeHub Icons `nvidia-color` |
| `ollama-local` | Ollama Local | `ollama.svg` | LobeHub Icons `ollama` |
| `ollama` | Ollama Cloud | `ollama.svg` | LobeHub Icons `ollama` |
| `ollama-search` | Ollama Search | `ollama.svg` | LobeHub Icons `ollama` |
| `openai` | OpenAI | `openai.svg` | LobeHub Icons `openai` |
| `opencode-go` | OpenCode Go | `opencode.svg` | LobeHub Icons `opencode` |
| `opencode-zen` | OpenCode Zen | `opencode.svg` | LobeHub Icons `opencode` |
| `opencode` | OpenCode Free | `opencode.svg` | LobeHub Icons `opencode` |
| `openrouter` | OpenRouter | `openrouter.svg` | LobeHub Icons `openrouter-color` |
| `perplexity-web` | Perplexity Web (Pro/Max) | `perplexity.svg` | LobeHub Icons `perplexity-color` |
| `perplexity` | Perplexity | `perplexity.svg` | LobeHub Icons `perplexity-color` |
| `perplexity-agent` | Perplexity Agent | `perplexity.svg` | LobeHub Icons `perplexity-color` |
| `qoder` | Qoder | `qoder.svg` | LobeHub Icons `qoder-color` |
| `qoder-cn` | Qoder CN | `qoder.svg` | LobeHub Icons `qoder-color` |
| `recraft` | Recraft | `recraft.svg` | LobeHub Icons `recraft` |
| `runwayml` | Runway ML | `runway.svg` | LobeHub Icons `runway` |
| `sdwebui` | SD WebUI | `automatic.svg` | LobeHub Icons `automatic-color` |
| `searchapi` | SearchAPI | `searchapi.svg` | LobeHub Icons `searchapi` |
| `searxng` | SearXNG | `searxng.svg` | LobeHub Icons `searxng-color` |
| `serper` | Serper | `serper.png` | Website resmi: https://serper.dev/apple-touch-icon.png |
| `siliconflow` | SiliconFlow | `siliconcloud.svg` | LobeHub Icons `siliconcloud-color` |
| `sensenova` | SenseNova | `sensenova.svg` | LobeHub Icons `sensenova-color` |
| `stability-ai` | Stability AI | `stability.svg` | LobeHub Icons `stability-color` |
| `tavily` | Tavily | `tavily.svg` | LobeHub Icons `tavily-color` |
| `together` | Together AI | `together.svg` | LobeHub Icons `together-color` |
| `topaz` | Topaz | `topazlabs.svg` | LobeHub Icons `topazlabs` |
| `venice` | Venice AI | `venice.svg` | LobeHub Icons `venice-color` |
| `vercel-ai-gateway` | Vercel AI Gateway | `vercel.svg` | LobeHub Icons `vercel` |
| `vertex-partner` | Vertex Partner | `vertexai.svg` | LobeHub Icons `vertexai-color` |
| `vertex` | Vertex AI | `vertexai.svg` | LobeHub Icons `vertexai-color` |
| `volcengine-ark` | Volcengine Ark | `volcengine.svg` | LobeHub Icons `volcengine-color` |
| `voyage-ai` | Voyage AI | `voyage.svg` | LobeHub Icons `voyage-color` |
| `xai` | xAI (Grok) | `xai.svg` | LobeHub Icons `xai` |
| `xiaomi-mimo` | Xiaomi MiMo | `xiaomimimo.svg` | LobeHub Icons `xiaomimimo` |
| `xiaomi-tokenplan` | Xiaomi MiMo (Token Plan) | `xiaomimimo.svg` | LobeHub Icons `xiaomimimo` |
| `youcom` | You.com Search | `youcom.svg` | Website resmi: https://you.com/icon.svg |
| `alims-intl` | Alibaba Studio | `bailian.svg` | LobeHub Icons `bailian-color` |
| `codebuddy-intl` | CodeBuddy | `codebuddy.svg` | LobeHub Icons `codebuddy-color` |
| `zed` | Zed | `zedindustries.svg` | Simple Icons `zedindustries` |
| `api-airforce` | API.airforce | `api-airforce.png` | Website resmi: https://api.airforce/airforce-logo.png |
| `baidu` | Baidu Qianfan | `baiducloud.svg` | LobeHub Icons `baiducloud-color` |
| `bazaarlink` | Bazaarlink | `bazaarlink.svg` | Website resmi: https://bazaarlink.ai/favicon.svg |
| `kilo-gateway` | Kilo Gateway | `kilocode.svg` | LobeHub Icons `kilocode` |
| `llm7` | LLM7 | `llm7.png` | Website resmi: https://llm7.io/favicons/apple-touch-icon.png |
| `sambanova` | SambaNova | `sambanova.svg` | LobeHub Icons `sambanova-color` |
| `tencent` | Tencent Hunyuan | `hunyuan.svg` | LobeHub Icons `hunyuan-color` |
| `morph` | Morph | `morph.svg` | LobeHub Icons `morph-color` |
| `poolside` | Poolside | `poolside.svg` | LobeHub Icons `poolside-color` |
| `tokenrouter` | TokenRouter | `tokenrouter.png` | Website resmi: https://www.tokenrouter.com/logo-without-title.png |
| `fish-audio` | Fish Audio | `fishaudio.svg` | LobeHub Icons `fishaudio` |
| `alitp-intl` | Alibaba Token Plan | `alibabacloud.svg` | LobeHub Icons `alibabacloud-color` |
| `xquik` | Xquik | `xquik.svg` | Website resmi: https://xquik.com/icon.svg |
| `tokenharbor` | Token Harbor | `tokenharbor.svg` | Website resmi: https://tokenharbor.ai/icon.svg |
| `dahl` | Dahl Inference | `dahl.svg` | Website resmi: https://inference.dahl.global/favicon.svg |
| `atria` | Atria Dawn | `atria.png` | Website resmi: https://atria-asi.ai/releases/atria-dawn/atria-dawn-20261024-34b1af8-r24/assets/atria-logo.png |
| `agnes` | Agnes AI | `agnesai.svg` | LobeHub Icons `agnesai` |
| `bai` | B.AI | `bai.png` | Website resmi: https://b.ai/favicon.ico |
| `tinyfish` | TinyFish | `tinyfish.png` | Website resmi: https://www.tinyfish.ai/favicon-for-app/icon0.svg |
| `muse` | Muse (Meta Model API) | `muse.svg` | LobeHub Icons `muse-color` |
| `minimax-code` | MiniMax Code | `minimax.svg` | LobeHub Icons `minimax-color` |
| `minimax-code-global` | MiniMax Code (Global) | `minimax.svg` | LobeHub Icons `minimax-color` |
| `bedrock` | AWS Bedrock | `bedrock.svg` | LobeHub Icons `bedrock-color` |
| `bedrock-xai` | AWS Bedrock (xAI) | `bedrock.svg` | LobeHub Icons `bedrock-color` |
| `nous` | Nous Research | `nousresearch.svg` | LobeHub Icons `nousresearch` |
| `deepseek-web` | DeepSeek Web | `deepseek.svg` | LobeHub Icons `deepseek-color` |
| `gemini-web` | Gemini Web | `gemini.svg` | LobeHub Icons `gemini-color` |
| `muse-web` | Muse Web | `muse.svg` | LobeHub Icons `muse-color` |
| `chatgpt-web` | ChatGPT Web | `openai.svg` | LobeHub Icons `openai` |
| `runcrate` | Runcrate | `runcrate.png` | Website resmi: https://www.runcrate.ai/apple-touch-icon.png |
| `nace` | Nace Drex | `nace.svg` | Website resmi: https://www.nace.ai/icon.svg |
| `workbuddy` | WorkBuddy | `workbuddy.svg` | LobeHub Icons `workbuddy-color` |
| `sumopod` | SumoPod | `sumopod.png` | Website resmi: https://sumopod.com/apple-touch-icon.png |
| `wusrouter` | WusRouter | `wusrouter.png` | Website resmi: https://wusrouter.com/logo.png |
| `nibierouter` | NibieRouter | `nibierouter.svg` | Website resmi: https://router.nibie.app/landing/mark.svg (varian terang dihapus, pelat dikunci gelap) |
| `ariaseta-router` | Ariaseta Router | `ariaseta.svg` | Website resmi: https://router.ariaseta.com/favicon.svg |
