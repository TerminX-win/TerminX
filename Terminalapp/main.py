import os
import sys
import time

def cmd():
    while True:
        command = input("Enter cmd: ").strip()
        
        if command == 'settings':
            print("""
            1. Apply and exit
            """)
            choice = input('> ').strip()
            if choice == "1":
                print("Application will close to apply changes (5 seconds)")
                time.sleep(5.0)
                sys.exit(0)

        elif command == "exit":
            sys.exit(0)
        
        else:
            os.system(command)

cmd()
