# Hey Twin

The goal: say "Hey Twin, dim the office" and see it happen in the room and in the 3D twin, with nothing you say leaving your PC.

**Hey Twin is an experiment, not a finished feature.** It is off by default, needs model files you install yourself, and needs [Home Assistant](home-assistant.md) to control anything.

## What is proven

| Step | Status | Evidence |
| --- | --- | --- |
| Speech to text on this PC | Works in testing | One spoken command was decoded in 1.2 s, another in 0.35 s, on an RTX 3080 PC |
| Command to action | Works in testing | "Dim to 20 percent" reached a simulated Home Assistant as `light.turn_on` at 20% |
| Direct command (press, speak, press) | Works in testing | 1.5 s from *Finish command* to its response |
| Waking on "Okay Twinhaus" | One success | One live test. No accuracy or false-wake rate measured |
| Waking on "Hey Twin" | **Not reliable** | It missed natural, quick speech |
| Controlling a real Home Assistant by voice | **Not proven** | Never run end to end |
| Refusing to unlock or open things | Works in testing | Covered by unit and end-to-end tests |

## Roadmap

1. **A wake phrase that works.** Measure misses and false wakes over hours of ordinary room sound, then train or choose a model for "Hey Twin". Until it passes, press-to-speak is the main path.
2. **A real home, end to end.** Voice to a real Home Assistant to a real lamp, with timings.
3. **One-click setup.** Download the models from inside the app, with sizes and licences shown first.
4. **Talk to the twin.** Send sentences that are not device commands to the AI agent: "Hey Twin, what would this room look like in green?"
5. **Answer back.** A short spoken or on-screen reply from a local voice.

## How it works

With Hey Twin on, a small keyword model listens to the microphone and keeps only the last second of sound in memory. After the wake phrase, voice activity detection collects one sentence and [Parakeet](https://huggingface.co/nvidia/parakeet-tdt-0.6b-v2) turns it into text locally. A plain parser, not an AI, matches it to a device and room. If two devices fit, it asks. No audio is saved. **Mute** stops the microphone and cancels a command in progress.

It follows the same [fixed safety list](home-assistant.md#what-it-will-not-do) as the AI.

## Try it

You need to be comfortable editing a JSON file.

1. Download these from the [sherpa-onnx releases](https://github.com/k2-fsa/sherpa-onnx/releases):
   - Parakeet TDT 0.6B v2, int8 (CC BY 4.0)
   - Silero VAD
   - the `sherpa-onnx-kws-zipformer-zh-en-3M-2025-12-20` keyword model (Apache 2.0)
2. Add a `voice` object to `config.json` ([where it lives](configuration.md#data-folder)) with the full path to each file:

   ```json
   "voice": {
     "wake_phrase": "Okay Twinhaus",
     "keywords": "C:/models/okay_twinhaus_phonemes.txt",
     "kws_encoder": "...", "kws_decoder": "...", "kws_joiner": "...", "kws_tokens": "...",
     "vad_model": "...",
     "asr_encoder": "...", "asr_decoder": "...", "asr_joiner": "...", "asr_tokens": "..."
   }
   ```

   `tools/okay_twinhaus_phonemes.txt` is the matching keyword file. For **Speak a command** alone, the four `asr_*` paths are enough.
3. Restart Twinhaus. The voice controls now show in **Controls**. Choose the microphone and the room it is in.
4. Choose **Speak a command**, say "turn on the lamp", then **Finish command**. Try **Enable** for the wake phrase after that works.

The models run on the processor unless you supply a CUDA build of sherpa-onnx through `SHERPA_ONNX_LIB_DIR` when you compile.

## Testing without a home

`tools/manual-voice-fixture.ps1` opens a throwaway home connected to a scripted Home Assistant on this PC only. It needs Python with `aiohttp`, the models above under `target/models`, and the CUDA build of sherpa-onnx.
