Glint - a fast photo viewer for Windows
https://github.com/likeBloodMoon/glint

Run glint.exe, or drag a picture, a folder or an archive (.cbz .zip .cb7 .7z) onto it. Press F1 for all
shortcuts and Ctrl+K for every command.

Google Photos export (Google Takeout):
  Drag one of the takeout-...-001.zip files onto Glint (or Ctrl+O). It finds the other parts next to it and
  offers to unpack them all into one folder per album, with each file's date set to when the photo was taken.
  Already extracted? Open the Takeout folder with Ctrl+Shift+O (or drag it on). You get the whole library in
  one grid by date taken, each photo once, with filters for album, year, person, favourites and a search box.

Make it the app for your pictures: say yes to the question on the first start, or use
"Make Glint the default photo viewer" in the command palette. No admin rights needed.
Portable mode: put an empty file named glint.portable next to glint.exe; settings and thumbnails
then stay in a GlintData folder beside it and nothing is written anywhere else.
Fast start: the picture you open is drawn at once in a plain window, and the toolbar and the rest take its
place a moment later. It copies the window of your last session, so it starts with the second launch.
Switch it off in Settings > Performance if you ever see the picture jump or blink at the start.
Measure the launch time on your PC (20 warm launches, median, and where the time goes):
    powershell -ExecutionPolicy Bypass -File bench.ps1 -Image C:\path\to\photo.jpg
    add -NoFirstFrame to measure without the fast start
