//! The camera and printers.

use crate::Row;

pub const ROWS: &[Row] = &[
    ["camera", "caméra", "cámara", "Kamera"],
    ["privacy", "confidentialité", "privacidad", "Privatsphäre"],
    ["who can see and hear you", "qui peut vous voir et vous entendre", "quién puede verle y oírle", "wer Sie sehen und hören kann"],
    ["may use", "peut utiliser", "puede usar", "darf benutzen"],
    ["the camera", "la caméra", "la cámara", "die Kamera"],
    ["forbid", "bloquer", "bloquear", "sperren"],
    ["nothing: a program that wants to makes arcane ask you", "rien : arcane vous demande quand un programme le veut", "nada: arcane le pregunta si un programa lo quiere", "nichts: will es ein Programm, fragt arcane Sie"],
    ["while the screen is locked, the camera is off and no recording starts", "écran verrouillé, la caméra est éteinte et aucun enregistrement ne commence", "pantalla bloqueada: la cámara está apagada y no empieza ninguna grabación", "bei gesperrtem Bildschirm ist die Kamera aus und keine Aufnahme beginnt"],
    ["let it see through the camera?", "peut-il voir par la caméra ?", "¿dejar que vea por la cámara?", "darf es durch die Kamera sehen?"],
    ["too many programs are allowed already: settings, privacy", "trop de programmes sont déjà autorisés : réglages, confidentialité", "ya hay demasiados programas permitidos: ajustes, privacidad", "zu viele Programme sind schon zugelassen: Einstellungen, Privatsphäre"],
    ["let it listen to the microphone?", "peut-il écouter le micro ?", "¿dejar que escuche el micrófono?", "darf es das Mikrofon abhören?"],
    ["ask to see through the camera", "demander à voir par la caméra", "pedir ver por la cámara", "fragen, ob es durch die Kamera sehen darf"],
    // The program.
    ["no camera is plugged in", "aucune caméra n’est branchée", "no hay ninguna cámara conectada", "keine Kamera angeschlossen"],
    ["another program is using the camera", "un autre programme utilise la caméra", "otro programa está usando la cámara", "ein anderes Programm benutzt die Kamera"],
    ["arcane asks you whether this window may see", "arcane vous demande si cette fenêtre peut voir", "arcane le pregunta si esta ventana puede ver", "arcane fragt Sie, ob dieses Fenster sehen darf"],
    ["the camera is not allowed here", "la caméra n’est pas autorisée ici", "la cámara no está permitida aquí", "die Kamera ist hier nicht erlaubt"],
    ["waiting for the camera", "en attente de la caméra", "esperando a la cámara", "warte auf die Kamera"],
    ["take a photo", "prendre une photo", "hacer una foto", "Foto aufnehmen"],
    ["the photo could not be saved", "la photo n’a pas pu être enregistrée", "no se pudo guardar la foto", "das Foto ließ sich nicht speichern"],
    ["saved: {}", "enregistrée : {}", "guardada: {}", "gespeichert: {}"],
];
