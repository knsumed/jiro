//! What arcane says of Bluetooth: the settings page and jsh's `bluetooth`.

use crate::Row;

pub const ROWS: &[Row] = &[
    ["controller", "manette", "mando", "Controller"],
    ["audio", "audio", "audio", "Audio"],
    // The state of a device.
    ["not paired", "non associé", "no vinculado", "nicht gekoppelt"],
    ["pairing", "association", "vinculando", "wird gekoppelt"],
    ["paired", "associé", "vinculado", "gekoppelt"],
    ["connecting", "connexion", "conectando", "verbindet"],
    ["connected", "connecté", "conectado", "verbunden"],
    // The state of the adapter.
    ["does not work", "ne marche pas", "no funciona", "geht nicht"],
    ["looking for devices", "recherche d’appareils", "buscando dispositivos", "sucht nach Geräten"],
    // What went wrong.
    ["bluetooth is off", "le Bluetooth est éteint", "el Bluetooth está apagado", "Bluetooth ist aus"],
    ["no bluetooth adapter", "pas d’adaptateur Bluetooth", "no hay adaptador Bluetooth", "kein Bluetooth-Adapter"],
    [" - plug one into a USB port.", " - branchez-en un sur un port USB.", " - conecte uno a un puerto USB.", " - einen an USB anschließen."],
    ["the adapter does not answer", "l’adaptateur ne répond pas", "el adaptador no responde", "der Adapter antwortet nicht"],
    ["this adapter needs a firmware arcane does not have", "cet adaptateur a besoin d’un micrologiciel qu’arcane n’a pas", "este adaptador necesita un firmware que arcane no tiene", "dieser Adapter braucht eine Firmware, die arcane nicht hat"],
    ["this firmware file is missing", "ce micrologiciel manque", "falta este firmware", "diese Firmware fehlt"],
    ["this firmware file is damaged", "ce micrologiciel est abîmé", "este firmware está dañado", "diese Firmware ist beschädigt"],
    ["the adapter refuses its firmware", "l’adaptateur refuse son micrologiciel", "el adaptador rechaza su firmware", "der Adapter lehnt seine Firmware ab"],
    ["this adapter is too old", "cet adaptateur est trop ancien", "este adaptador es demasiado antiguo", "dieser Adapter ist zu alt"],
    ["no such device", "aucun appareil de ce numéro", "no hay ese dispositivo", "kein solches Gerät"],
    ["it is paired already", "il est déjà associé", "ya está vinculado", "es ist schon gekoppelt"],
    ["something else is being connected", "un autre appareil se connecte", "se está conectando otro", "ein anderes Gerät verbindet sich"],
    ["too many paired devices: forget one", "trop d’appareils associés : oubliez-en un", "demasiados vinculados: olvide uno", "zu viele gekoppelt: eines vergessen"],
    ["too many devices are connected", "trop d’appareils sont connectés", "hay demasiados conectados", "zu viele Geräte verbunden"],
    ["not enough random numbers yet: type or move the mouse a little", "pas encore assez de hasard : tapez ou bougez un peu la souris", "aún falta azar: escriba o mueva un poco el ratón", "noch zu wenig Zufall: etwas tippen oder die Maus bewegen"],
    ["it does not answer", "il ne répond pas", "no responde", "es antwortet nicht"],
    ["press one of its keys or buttons, to wake it up", "appuyez sur une de ses touches pour le réveiller", "pulse una de sus teclas para despertarlo", "eine seiner Tasten drücken, um es zu wecken"],
    ["it lost the key of this PC: forget it and pair again", "il a perdu la clé de ce PC : oubliez-le et associez-le", "perdió la clave de este PC: olvídelo y vincúlelo", "kennt diesen PC nicht mehr: vergessen und neu koppeln"],
    ["arcane cannot read what it sends", "arcane ne sait pas lire ce qu’il envoie", "arcane no sabe leer lo que envía", "arcane kann nicht lesen, was es sendet"],
    ["arcane cannot play to it", "arcane ne sait pas y jouer de son", "arcane no puede reproducir en él", "arcane kann darauf nichts abspielen"],
    ["its keys are too short to be safe", "ses clés sont trop courtes pour être sûres", "sus claves son demasiado cortas", "seine Schlüssel sind zu kurz"],
    ["not paired: the code was wrong", "non associé : le code était faux", "no vinculado: el código era erróneo", "nicht gekoppelt: der Code war falsch"],
    ["not paired: it does not pair safely", "non associé : sa méthode n’est pas sûre", "no vinculado: su método no es seguro", "nicht gekoppelt: es koppelt nicht sicher"],
    ["not paired: its keys are too short to be safe", "non associé : ses clés sont trop courtes", "no vinculado: sus claves son muy cortas", "nicht gekoppelt: zu kurze Schlüssel"],
    ["not paired: the device said no", "non associé : l’appareil a refusé", "no vinculado: el dispositivo no quiso", "nicht gekoppelt: das Gerät lehnte ab"],
    ["not paired: it took too long", "non associé : c’était trop long", "no vinculado: tardó demasiado", "nicht gekoppelt: es dauerte zu lange"],
    ["not paired: the device went away", "non associé : l’appareil est parti", "no vinculado: el dispositivo se fue", "nicht gekoppelt: das Gerät ist weg"],
    // Questions.
    ["type {} on {}, then enter", "tapez {} sur {}, puis entrée", "escriba {} en {} y pulse intro", "{} auf {} tippen, dann Enter"],
    ["does {1} show {0}?", "{1} affiche-t-il {0} ?", "¿muestra {1} {0}?", "zeigt {1} {0}?"],
    ["{} shows no code: anyone near could be it. Pair?", "{} ne montre aucun code : est-ce le bon ? L’associer ?", "{} no muestra código: ¿es el suyo? ¿Vincularlo?", "{} zeigt keinen Code: ist es das richtige? Koppeln?"],
    // Buttons.
    ["pair", "associer", "vincular", "koppeln"],
    ["connect", "connecter", "conectar", "verbinden"],
    ["disconnect", "couper", "desconectar", "trennen"],
    ["forget", "oublier", "olvidar", "vergessen"],
    ["press the pairing button of a device, then search", "mettez l’appareil en mode association, puis cherchez", "ponga el dispositivo en modo vinculación y busque", "das Gerät in den Kopplungsmodus setzen, dann suchen"],
    // The command.
    ["bluetooth: {}", "bluetooth : {}", "bluetooth: {}", "bluetooth: {}"],
    ["usage: bluetooth [on|off|scan|yes|no | pair|connect|disconnect|forget <number>]", "usage : bluetooth [on|off|scan|yes|no | pair|connect|disconnect|forget <numéro>]", "uso: bluetooth [on|off|scan|yes|no | pair|connect|disconnect|forget <número>]", "Aufruf: bluetooth [on|off|scan|yes|no | pair|connect|disconnect|forget <Nummer>]"],
    ["(answer with: bluetooth yes, or bluetooth no)", "(répondez par : bluetooth yes, ou bluetooth no)", "(responda con: bluetooth yes, o bluetooth no)", "(antworten mit: bluetooth yes oder bluetooth no)"],
];
