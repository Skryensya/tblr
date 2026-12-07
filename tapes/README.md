# Grabaciones

El GIF del README sale de estos guiones, con [VHS](https://github.com/charmbracelet/vhs).

```sh
brew install vhs ttyd      # y ffmpeg
cargo build --release
vhs tapes/tour.tape        # escribe docs/tour.gif
```

- `style.tape` es el aspecto (tamaño, tema, letra).
- `demo.sh` arranca tblr con datos inventados, una carpeta temporal como `HOME` y el entorno vacío: una
  grabación nunca muestra nada propio.
