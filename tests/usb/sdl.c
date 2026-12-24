// A gamepad as games made with SDL 2 see it: the real library finds it in
// /dev/input, knows its buttons, and reads them. The few functions used are
// declared here, so that only the library is needed.
#include <stdint.h>
#include <stdio.h>

int SDL_Init(uint32_t what);
const char *SDL_GetError(void);
void SDL_Delay(uint32_t ms);
int SDL_NumJoysticks(void);
void SDL_GameControllerUpdate(void);
int SDL_IsGameController(int index);
struct pad *SDL_GameControllerOpen(int index);
const char *SDL_GameControllerName(struct pad *);
int SDL_GameControllerGetAttached(struct pad *);
uint8_t SDL_GameControllerGetButton(struct pad *, int button);
int16_t SDL_GameControllerGetAxis(struct pad *, int axis);

int main(void) {
  setvbuf(stdout, 0, _IOLBF, 0);
  if (SDL_Init(0x2000)) { printf("sdl: %s\n", SDL_GetError()); return 1; }
  struct pad *p = 0;
  printf("sdl: %d at first\n", SDL_NumJoysticks());
  for (int ms = 0, a = 0, x = 0; ms < 25000; ms += 10, SDL_Delay(10)) {
    SDL_GameControllerUpdate();
    if (!p) {
      if (!SDL_NumJoysticks()) continue;
      p = SDL_IsGameController(0) ? SDL_GameControllerOpen(0) : 0;
      if (!p) { printf("sdl: not a gamepad it knows: %s\n", SDL_GetError()); return 1; }
      printf("sdl: %s\n", SDL_GameControllerName(p));
    }
    if (SDL_GameControllerGetButton(p, 0) != a) printf("sdl: A %s\n", (a = !a) ? "down" : "up");
    int now = SDL_GameControllerGetAxis(p, 0);
    if (now != x) printf("sdl: left stick at %d\n", x = now);
    if (!SDL_GameControllerGetAttached(p)) { printf("sdl: taken out\n"); return 0; }
  }
  printf("sdl: waited too long\n");
  return 1;
}
