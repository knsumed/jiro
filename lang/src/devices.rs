//! The camera and printers.

use crate::Row;

pub const ROWS: &[Row] = &[
    ["camera", "caméra", "cámara", "Kamera"],
    ["privacy", "confidentialité", "privacidad", "Privatsphäre"],
    ["who can see through the camera", "qui peut voir par la caméra", "quién puede ver por la cámara", "wer durch die Kamera sieht"],
    ["may use the camera", "peut utiliser la caméra", "puede usar la cámara", "darf die Kamera benutzen"],
    ["forbid", "bloquer", "bloquear", "sperren"],
    ["nothing: a program that wants to makes arcane ask you", "rien : arcane vous demande quand un programme le veut", "nada: arcane le pregunta si un programa lo quiere", "nichts: will es ein Programm, fragt arcane Sie"],
    ["the camera is off while the screen is locked", "la caméra est éteinte quand l’écran est verrouillé", "la cámara está apagada con la pantalla bloqueada", "bei gesperrtem Bildschirm ist die Kamera aus"],
    ["let it see through the camera?", "peut-il voir par la caméra ?", "¿dejar que vea por la cámara?", "darf es durch die Kamera sehen?"],
    ["too many programs may see already: settings, privacy", "trop de programmes peuvent déjà voir : réglages, confidentialité", "ya pueden ver demasiados programas: ajustes, privacidad", "zu viele Programme dürfen schon sehen: Einstellungen, Privatsphäre"],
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
